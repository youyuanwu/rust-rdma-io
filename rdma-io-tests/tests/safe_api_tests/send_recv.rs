use super::*;
use rdma_io::v3::stream::{SendRecvConfig, SendRecvStream};

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_abort_handle_survives_handoff_without_retaining_the_stream() {
    use rdma_io_tonic::Handoff;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    run_v3_modes(require_v3_device!(), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        for released in [false, true] {
            let (client, mut server) = tokio::try_join!(
                SendRecvStream::connect(&handle, addr, SendRecvConfig::default()),
                SendRecvStream::accept(&listener, SendRecvConfig::default()),
            )
            .unwrap();
            let (mut adapter, drain) = Handoff::<SendRecvStream>::new(client);
            let abort = adapter.abort_handle();
            if released {
                drop(adapter);
                assert!(abort.abort());
            } else {
                assert!(abort.abort());
                assert!(adapter.write_all(b"late").await.is_err());
                assert!(server.read(&mut [0]).await.is_err());
                drop(adapter);
            }
            assert!(drain.await.is_err());
            assert!(!abort.abort());
        }
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_stream_plain_send_wire_and_cancellation() {
    use futures_util::FutureExt;
    use rdma_io::v3::{RecvEvent, op};
    use std::io::IoSlice;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    run_v3_modes(require_v3_device!(), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        let pool = PoolConfig {
            buffer_size: 5,
            buffer_count: 1,
        };
        let config = SendRecvConfig {
            send: pool,
            recv: PoolConfig {
                buffer_count: 2,
                ..pool
            },
        };
        let (mut stream, peer) = tokio::try_join!(
            retry_addr_in_use("v3 stream connect", || SendRecvStream::connect(
                &handle, addr, config
            )),
            listener.accept()
        )
        .unwrap();

        let mut byte = [0];
        assert!(stream.read(&mut byte).now_or_never().is_none());
        let buf = RegisteredBuf::register(peer.pd(), vec![0; 16]).unwrap();
        let first = peer.try_submit(op::Recv::new(buf)).unwrap();
        assert_eq!(stream.write(&[]).await.unwrap(), 0);
        let slices = [
            IoSlice::new(b""),
            IoSlice::new(b"ab"),
            IoSlice::new(b"cdef"),
        ];
        assert_eq!(stream.write_vectored(&slices).await.unwrap(), 5);
        // The single-thread driver has not reaped the only send slot yet.
        assert!(stream.write(b"lost").now_or_never().is_none());
        assert!(stream.flush().now_or_never().is_none());
        stream.flush().await.unwrap();
        let (event, buf) = first.await;
        assert_eq!(event.unwrap(), RecvEvent::Message { len: 5, imm: None });
        assert_eq!(buf.as_slice(), b"abcde");
        let second = peer.try_submit(op::Recv::new(buf)).unwrap();
        stream.write_all(b"f").await.unwrap();
        stream.flush().await.unwrap();
        let (event, buf) = second.await;
        assert_eq!(event.unwrap(), RecvEvent::Message { len: 1, imm: None });
        assert_eq!(buf.as_slice(), b"f");

        let fin = peer.try_submit(op::Recv::new(buf)).unwrap();
        assert!(stream.shutdown().now_or_never().is_none());
        assert!(stream.write(b"x").await.is_err());
        stream.shutdown().await.unwrap();
        stream.shutdown().await.unwrap();
        let (event, mut buf) = fin.await;
        assert_eq!(event.unwrap(), RecvEvent::Message { len: 0, imm: None });
        buf.as_mut_slice()[0] = 2;
        buf.set_len(1).unwrap();
        let (result, mut buf) = peer.send(buf).await;
        result.unwrap();
        buf.as_mut_slice()[..5].copy_from_slice(b"reply");
        buf.set_len(5).unwrap();
        let (result, mut buf) = peer.send(buf).await;
        result.unwrap();
        buf.set_len(0).unwrap();
        let (result, mut buf) = peer.send(buf).await;
        result.unwrap();
        buf.as_mut_slice()[0] = 2;
        buf.set_len(1).unwrap();
        peer.send(buf).await.0.unwrap();
        stream.read_exact(&mut byte).await.unwrap();
        assert_eq!(byte, [2]);
        let mut rest = Vec::new();
        stream.read_to_end(&mut rest).await.unwrap();
        assert_eq!(rest, b"reply");
        assert_eq!(stream.read(&mut byte).await.unwrap(), 0);
        assert_eq!(
            stream.write(b"x").await.unwrap_err().kind(),
            std::io::ErrorKind::BrokenPipe
        );
        stream.finish().await.unwrap();
        assert_eq!(
            peer.closed().await,
            rdma_io::v3::CloseReason::PeerDisconnected
        );
        peer.retired().await.unwrap();
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_stream_bidirectional_backpressure() {
    use futures_util::io::{AsyncReadExt, AsyncWriteExt};

    run_v3_modes(require_v3_device!(), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        let config = SendRecvConfig {
            send: PoolConfig {
                buffer_size: 13,
                buffer_count: 2,
            },
            recv: PoolConfig {
                buffer_size: 13,
                buffer_count: 16,
            },
        };
        let (client, server) = tokio::try_join!(
            retry_addr_in_use("v3 stream connect", || SendRecvStream::connect(
                &handle, addr, config
            )),
            SendRecvStream::accept(&listener, config),
        )
        .unwrap();
        assert_eq!(client.peer_addr(), Some(addr));
        assert_eq!(server.peer_addr().unwrap().ip(), addr.ip());
        let (mut cr, mut cw) = client.split();
        let (mut sr, mut sw) = server.split();
        let a: Vec<_> = (0..=255_u8).cycle().take(1025).collect();
        let b: Vec<_> = a.iter().rev().copied().collect();
        let mut received_a = vec![0; a.len()];
        let mut received_b = vec![0; b.len()];
        tokio::try_join!(
            cw.write_all(&a),
            sw.write_all(&b),
            sr.read_exact(&mut received_a),
            cr.read_exact(&mut received_b),
        )
        .unwrap();
        assert_eq!(received_a, a);
        assert_eq!(received_b, b);
        cw.write_all(b"end").await.unwrap();
        tokio::try_join!(cw.close(), sw.close()).unwrap();
        cw.close().await.unwrap();
        assert!(cw.write(b"again").await.is_err());
        let mut tail = Vec::new();
        sr.read_to_end(&mut tail).await.unwrap();
        assert_eq!(tail, b"end");
        assert_eq!(cr.read(&mut [0]).await.unwrap(), 0);
        let mut client = cr.reunite(cw).unwrap();
        let mut server = sr.reunite(sw).unwrap();
        tokio::try_join!(client.finish(), server.finish()).unwrap();
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_stream_half_close_and_resume_finish_with_independent_drivers() {
    use futures_util::FutureExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let ctx = require_v3_device!();
    for mode in V3_MODES {
        tokio::time::timeout(Duration::from_secs(10), async {
            let build = || {
                RdmaDriver::builder()
                    .reactor(TokioReactor)
                    .completion_mode(mode)
                    .build(ctx.clone())
                    .unwrap()
            };
            let (client, cd) = build();
            let (server, sd) = build();
            let cp = tokio::spawn(cd.run());
            let sp = tokio::spawn(sd.run());
            let listener = listen_v3(&server).await;
            let addr = connect_addr_for(Some(listener.local_addr()));
            let pool = PoolConfig {
                buffer_size: 4,
                buffer_count: 1,
            };
            let config = SendRecvConfig {
                send: pool,
                recv: pool,
            };
            for connector_first in [true, false] {
                let (mut a, mut b) = tokio::try_join!(
                    SendRecvStream::connect(&client, addr, config),
                    SendRecvStream::accept(&listener, config),
                )
                .unwrap();
                let (first, second) = if connector_first {
                    (&mut a, &mut b)
                } else {
                    (&mut b, &mut a)
                };
                first.write_all(b"req").await.unwrap();
                assert!(first.shutdown().now_or_never().is_none());
                assert!(first.write(b"x").await.is_err());
                first.shutdown().await.unwrap();
                assert_eq!(second.read(&mut []).await.unwrap(), 0);
                assert_eq!(
                    second.finish().await.unwrap_err().kind(),
                    std::io::ErrorKind::InvalidInput
                );
                let mut request = Vec::new();
                second.read_to_end(&mut request).await.unwrap();
                assert_eq!(request, b"req");
                second.write_all(b"last").await.unwrap();
                if connector_first {
                    second.shutdown().await.unwrap();
                }
                assert!(second.finish().now_or_never().is_none());
                assert!(second.write(b"x").await.is_err());
                let mut byte = [0];
                first.read_exact(&mut byte).await.unwrap();
                assert_eq!(byte, [b'l']);
                assert_eq!(
                    first.finish().await.unwrap_err().kind(),
                    std::io::ErrorKind::InvalidInput
                );
                let drain = async {
                    let mut tail = Vec::new();
                    first.read_to_end(&mut tail).await?;
                    assert_eq!(tail, b"ast");
                    first.finish().await
                };
                tokio::try_join!(drain, second.finish()).unwrap();
                tokio::try_join!(first.finish(), second.finish()).unwrap();
                assert_eq!(first.read(&mut byte).await.unwrap(), 0);
            }
            client.shutdown();
            server.shutdown();
            cp.await.unwrap().unwrap();
            sp.await.unwrap().unwrap();
        })
        .await
        .unwrap_or_else(|_| panic!("{mode:?} shutdown timed out"));
    }
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_stream_rejects_missing_fin_and_invalid_trailing_messages() {
    use rdma_io::v3::op;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    run_v3_modes(require_v3_device!(), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        for messages in [&[][..], &[0][..], &[0, 0][..], &[0, 3][..], &[0, 2, 2][..]] {
            let (mut stream, peer) = tokio::try_join!(
                SendRecvStream::connect(&handle, addr, SendRecvConfig::default()),
                listener.accept()
            )
            .unwrap();
            let slot = RegisteredBuf::register(peer.pd(), vec![0]).unwrap();
            let fin = peer.try_submit(op::Recv::new(slot)).unwrap();
            stream.shutdown().await.unwrap();
            let (event, mut slot) = fin.await;
            event.unwrap();
            for &message in messages {
                slot.as_mut_slice()[0] = message;
                slot.set_len(usize::from(message != 0)).unwrap();
                let (result, buf) = peer.send(slot).await;
                result.unwrap();
                slot = buf;
            }
            if messages.len() <= 1 {
                peer.close().await.unwrap();
            }
            if messages.is_empty() {
                assert_eq!(
                    stream.read(&mut [0]).await.unwrap_err().kind(),
                    std::io::ErrorKind::UnexpectedEof
                );
            } else {
                assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
                assert!(stream.finish().await.is_err(), "{messages:?}");
                assert!(stream.finish().await.is_err());
            }
            peer.retired().await.unwrap();
        }
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_stream_receiver_not_ready() {
    use futures_util::FutureExt;
    use tokio::io::AsyncWriteExt;

    // iWARP doesn't guarantee retry when the peer has no receive posted.
    run_v3_modes(require_v3_device!(ib), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        let mut config = SendRecvConfig::for_depth(23).unwrap();
        config.send.buffer_size = 1;
        let (mut stream, peer) = tokio::try_join!(
            retry_addr_in_use("v3 stream connect", || SendRecvStream::connect(
                &handle, addr, config
            )),
            listener.accept(),
        )
        .unwrap();
        // The whole pool must fit, even above the default 16-entry QP.
        // No peer receives exist yet, so only a real completion frees a slot.
        stream
            .write_all(&[7; 24])
            .now_or_never()
            .expect("all 24 sends should fit before the driver runs")
            .unwrap();
        assert!(stream.write(&[8]).now_or_never().is_none());
        let buf = RegisteredBuf::register(peer.pd(), vec![0]).unwrap();
        let ((event, buf), written) = tokio::join!(peer.recv_into(buf), stream.write(&[8]));
        event.unwrap();
        assert_eq!(buf.as_slice(), &[7]);
        assert_eq!(written.unwrap(), 1);
        assert!(stream.shutdown().now_or_never().is_none());
        assert!(stream.write(b"x").await.is_err());
        handle.abort();
        assert!(stream.flush().await.is_err());
        assert!(stream.shutdown().await.is_err());
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_stream_setup_and_abort() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    run_v3_modes(require_v3_device!(), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        let mut invalid = SendRecvConfig::default();
        invalid.send.buffer_count = 0;
        assert!(matches!(
            SendRecvStream::accept(&listener, invalid).await,
            Err(rdma_io::Error::InvalidArg(_))
        ));
        let mut oversized = SendRecvConfig::default();
        oversized.recv.buffer_count = i32::MAX as usize + 1;
        assert!(matches!(
            SendRecvStream::accept(&listener, oversized).await,
            Err(rdma_io::Error::InvalidArg(_))
        ));
        let config = SendRecvConfig::default();
        let (mut client, mut server) = tokio::try_join!(
            SendRecvStream::connect(&handle, addr, config),
            SendRecvStream::accept(&listener, config),
        )
        .unwrap();
        client.shutdown().await.unwrap();
        assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
        server.abort();
        assert!(server.finish().await.is_err());
        assert!(client.read(&mut [0]).await.is_err());

        let (mut stream, _peer) = tokio::try_join!(
            SendRecvStream::accept(&listener, SendRecvConfig::default()),
            connect_v3(&handle, addr),
        )
        .unwrap();
        handle.abort();
        progress.await.unwrap().unwrap();
        assert!(stream.read(&mut [0]).await.is_err());
        assert!(stream.write(b"after abort").await.is_err());
        assert!(stream.shutdown().await.is_err());
    })
    .await;
}
