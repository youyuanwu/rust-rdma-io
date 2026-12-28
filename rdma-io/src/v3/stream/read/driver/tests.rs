use super::*;
use crate::v3::driver::tests::{CM_REMOVAL, cm_fixture};
use crate::v3::op::private::Direction;
use crate::v3::stream::{ReadRingConfig, ReadRingStream, StreamRole, ring_io::exchange};
use crate::v3::{CompletionMode, DriverHandle, Listener, RdmaDriver, TokioReactor};
use crate::wc::WorkCompletion;
use futures::{AsyncReadExt, AsyncWriteExt, FutureExt};
use std::net::SocketAddr;
use std::time::Duration;

async fn run_modes(case: impl AsyncFn(&DriverHandle, &Listener)) {
    let device = require_rdma_device!(rxe);
    let _guard = CM_REMOVAL.lock().await;
    let (ctx, addr) = cm_fixture(&device);
    for mode in CompletionMode::TEST_MODES {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (handle, driver) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .completion_mode(mode)
                .build(ctx.clone())
                .unwrap();
            let driver = tokio::spawn(driver.run());
            let listener = handle.listen(SocketAddr::new(addr.ip(), 0)).await.unwrap();
            case(&handle, &listener).await;
            handle.shutdown();
            driver.await.unwrap().unwrap();
        })
        .await
        .unwrap_or_else(|_| panic!("{mode:?} timed out"));
    }
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn accepted_write_survives_proactive_read_rejection() {
    run_modes(async |handle, listener| {
        let config = ReadRingConfig {
            ring_capacity: 12,
            min_free_threshold: 0,
            send_pipeline: 5,
            recv_pipeline: 5,
            ..Default::default()
        };
        let prepared = handle
            .prepare_connect(listener.local_addr(), config.depths())
            .await
            .unwrap();
        let submitter = prepared.0.submitter.upgrade().unwrap();
        let ((mut stream, progress), (_peer, peer_progress)) = tokio::try_join!(
            ReadRingStream::establish(
                prepared,
                config,
                config.validate().unwrap(),
                StreamRole::Connector
            ),
            ReadRingStream::accept(listener, config),
        )
        .unwrap();
        // Force just the proactive READ to fail admission after a real WRITE.
        submitter.registry.set_read_limit(0);
        drop(submitter);
        let written = stream.write(b"hello").await;
        assert!(matches!(written, Ok(5)), "accepted WRITE lost: {written:?}");
        assert!(stream.flush().await.is_err());
        assert!(stream.write(b"retry").await.is_err());
        assert!(progress.await.is_err());
        assert!(peer_progress.await.is_err());
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn token_exchange_observes_abort_without_a_completion() {
    run_modes(async |handle, listener| {
        let (qp, peer) =
            tokio::try_join!(handle.connect(listener.local_addr()), listener.accept()).unwrap();
        let slot = |qp: &QueuePair| {
            let buf = RegisteredBuf::register(qp.pd(), vec![0; 32]).unwrap();
            qp.try_submit(op::Recv::new(buf)).unwrap()
        };
        let _peer_token = slot(&peer);
        let mut setup = std::pin::pin!(exchange(&qp, slot(&qp), [0; 32]));
        assert!(setup.as_mut().now_or_never().is_none());
        // The current-thread driver cannot deliver a CQE between these polls.
        qp.abort();
        assert!(
            matches!(
                setup.as_mut().now_or_never(),
                Some(Err(Error::ConnectionFault(_)))
            ),
            "token exchange still waiting for a CQE after abort"
        );
        qp.retired().await.unwrap();
        peer.closed().await;
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn ready_waits_for_acceptor_fin_collection_not_just_delivery() {
    run_modes(async |handle, listener| {
        let config = ReadRingConfig::default();
        let ((mut client, mut cp), (mut server, mut sp)) = tokio::try_join!(
            ReadRingStream::connect(handle, listener.local_addr(), config),
            ReadRingStream::accept(listener, config),
        )
        .unwrap();
        let control = client
            .shared
            .state
            .lock()
            .unwrap()
            .tx
            .as_ref()
            .unwrap()
            .remote_control;
        tokio::select! {
            result = client.close() => result.unwrap(),
            result = &mut cp => panic!("early protocol exit: {result:?}"),
        }
        let mut byte = [0];
        tokio::select! {
            n = server.read(&mut byte) => assert_eq!(n.unwrap(), 0),
            result = &mut sp => panic!("early protocol exit: {result:?}"),
        }
        assert!(server.close().now_or_never().is_none());
        // Post FIN, then withhold server progress even as its driver reaps CQEs.
        assert!((&mut sp).now_or_never().is_none());
        tokio::select! {
            n = client.read(&mut byte) => assert_eq!(n.unwrap(), 0),
            result = &mut cp => panic!("early protocol exit: {result:?}"),
        }
        // Pause connector probes too: the diagnostic READ shares their credit.
        let sample = RegisteredBuf::register(client.shared.qp.pd(), vec![0; 4]).unwrap();
        let (result, sample) = client.shared.qp.read(sample, control, 8).await;
        result.unwrap();
        assert_eq!(sample.as_slice(), [0; 4]);
        assert!((&mut cp).now_or_never().is_none());
        assert!(!client.shared.qp.is_closing());
        let cp = tokio::spawn(cp);
        let sp = tokio::spawn(sp);
        cp.await.unwrap().unwrap();
        sp.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn disconnect_waits_for_ready_read_collection() {
    run_modes(async |handle, listener| {
        for abort in [false, true] {
            let config = ReadRingConfig::default();
            let prepared = handle
                .prepare_connect(listener.local_addr(), config.depths())
                .await
                .unwrap();
            let registry = prepared.0.submitter.upgrade().unwrap().registry.clone();
            let ((mut client, mut cp), (mut server, mut sp)) = tokio::try_join!(
                ReadRingStream::establish(
                    prepared,
                    config,
                    config.validate().unwrap(),
                    StreamRole::Connector,
                ),
                ReadRingStream::accept(listener, config),
            )
            .unwrap();
            tokio::select! {
                result = client.close() => result.unwrap(),
                result = &mut cp => panic!("early connector exit: {result:?}"),
            }
            // Keep the connector paused until the acceptor has seen FIN,
            // collected its own FIN and published READY.
            tokio::select! {
                result = async {
                    assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
                    server.close().await
                } => result.unwrap(),
                result = &mut sp => panic!("early acceptor exit: {result:?}"),
            }
            while registry.unresolved() != config.recv_pipeline {
                tokio::task::yield_now().await;
            }

            // Only unused receives remain. Post the probe and poll it again
            // without yielding to the current-thread CQ dispatcher.
            assert!((&mut cp).now_or_never().is_none());
            assert_eq!(registry.unresolved(), config.recv_pipeline + 1);
            assert!((&mut cp).now_or_never().is_none());
            assert!(!client.shared.qp.is_closing());
            while registry.unresolved() != config.recv_pipeline {
                tokio::task::yield_now().await;
            }
            assert!(!client.shared.qp.is_closing());
            if abort {
                client.abort();
            } else {
                assert!((&mut cp).now_or_never().is_none());
                assert!(client.shared.qp.is_closing());
            }
            let (local, remote) = tokio::join!(cp, sp);
            if abort {
                assert!(local.is_err(), "abort lost to READY; peer: {remote:?}");
                client.shared.qp.retired().await.unwrap();
                server.shared.qp.retired().await.unwrap();
            } else {
                local.unwrap();
                remote.unwrap();
            }
        }
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn panic_release_before_first_driver_poll_aborts_instead_of_sending_fin() {
    run_modes(async |handle, listener| {
        let config = ReadRingConfig::default();
        let ((client, driver), (mut server, peer_driver)) = tokio::try_join!(
            ReadRingStream::connect(handle, listener.local_addr(), config),
            ReadRingStream::accept(listener, config),
        )
        .unwrap();
        let released = driver.released();
        let handler = tokio::spawn(async move {
            let _stream = client;
            panic!("handler abandoned its response");
        });
        assert!(handler.await.unwrap_err().is_panic());
        released.await;
        assert!(driver.await.is_err());
        assert!(peer_driver.await.is_err());
        assert!(server.read(&mut [0]).await.is_err());
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn default_pipeline_fits_both_queue_directions() {
    run_modes(async |handle, listener| {
        let config = ReadRingConfig::default();
        let ((mut stream, progress), (mut peer, peer_progress)) = tokio::try_join!(
            ReadRingStream::connect(handle, listener.local_addr(), config),
            ReadRingStream::accept(listener, config),
        )
        .expect("default read-ring queues");
        // The local three-WR guard blocks before notification low water.
        for i in 0..41u8 {
            assert!(matches!(stream.write(&[i]).now_or_never(), Some(Ok(1))));
        }
        assert!(stream.write(b"x").now_or_never().is_none());
        let progress = tokio::spawn(progress);
        let peer_progress = tokio::spawn(peer_progress);
        let mut data = [0; 41];
        peer.read_exact(&mut data).await.unwrap();
        assert_eq!(data, std::array::from_fn(|i| i as u8));
        stream.flush().await.unwrap();
        let payload = [0xab; 4097];
        let written = stream.write(&payload).await.unwrap();
        assert_eq!(written, 4096);
        stream.write_all(&payload[written..]).await.unwrap();
        let mut received = [0; 4097];
        peer.read_exact(&mut received).await.unwrap();
        assert_eq!(received, payload);
        stream.close().await.unwrap();
        assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
        peer.close().await.unwrap();
        assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
        progress.await.unwrap().unwrap();
        peer_progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn doorbell_heartbeat_and_flushed_head_preserve_final_data() {
    run_modes(async |handle, listener| {
        let config = ReadRingConfig {
            send_pipeline: 3,
            recv_pipeline: 3,
            ..Default::default()
        };
        let prepared = handle
            .prepare_connect(listener.local_addr(), config.depths())
            .await
            .unwrap();
        let submitter = prepared.0.submitter.upgrade().unwrap();
        let ((mut stream, mut progress), (mut peer, peer_progress)) = tokio::try_join!(
            ReadRingStream::establish(
                prepared,
                config,
                config.validate().unwrap(),
                StreamRole::Connector
            ),
            ReadRingStream::accept(listener, config),
        )
        .unwrap();
        let reading = || {
            progress
                .shared
                .state
                .lock()
                .unwrap()
                .tx
                .as_ref()
                .unwrap()
                .read
                .is_some()
        };
        stream.write_all(b"x").await.unwrap();
        assert!(!reading());
        // Withhold collection. There is ample byte space but the pipeline
        // guard must post an actual head READ before returning Pending.
        assert!(stream.write(b"cancelled").now_or_never().is_none());
        assert!(reading());
        let peer_progress = tokio::spawn(peer_progress);
        peer.write_all(b"last").await.unwrap();
        peer.flush().await.unwrap();
        let mut first = [0];
        tokio::select! {
            result = stream.read_exact(&mut first) => { result.unwrap(); }
            result = &mut progress => panic!("early exit: {result:?}"),
        }
        assert_eq!(&first, b"l");
        futures::future::poll_fn(|cx| {
            assert!(Pin::new(&mut progress).poll(cx).is_pending());
            let state = progress.shared.state.lock().unwrap();
            if state.tx.as_ref().unwrap().read.is_none() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
        // Inject a control flush before CM. No hardware WR owns this ticket.
        let mut wc = WorkCompletion::default();
        {
            let mut state = progress.shared.state.lock().unwrap();
            let tx = state.tx.as_mut().unwrap();
            let op = op::Read::new(tx.sample.take().unwrap(), tx.remote_control, 0);
            let posting = submitter
                .registry
                .try_register(op)
                .map_err(|(error, _)| error)
                .unwrap();
            wc.inner.qp_num = submitter.registry.qp_num();
            wc.inner.wr_id = posting.wr_id();
            wc.inner.status = rdma_io_sys::IBV_WC_WR_FLUSH_ERR;
            tx.read = Some(posting.posted().unwrap());
        }
        submitter.dispatch(Direction::Send, wc).unwrap();
        drop(submitter);
        assert!(matches!(
            progress.await,
            Err(crate::Error::WorkCompletion { .. })
        ));
        assert!(peer_progress.await.unwrap().is_err());
        let mut tail = Vec::new();
        assert!(stream.read_to_end(&mut tail).await.is_err());
        assert_eq!(tail, b"ast");
    })
    .await;
}
