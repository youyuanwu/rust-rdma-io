use super::*;
use rdma_io::v3::stream::{ReadRingConfig, ReadRingStream, RrsocketConfig, RrsocketStream};
use rdma_io::v3::{RegisteredWords, RemoteRegion};

async fn read_control(qp: &QueuePair, control: RemoteRegion, offset: usize) -> u32 {
    let sample = RegisteredBuf::register(qp.pd(), vec![0; 4]).unwrap();
    let (result, sample) = qp.read(sample, control, offset).await;
    result.unwrap();
    u32::from_ne_bytes(sample.as_slice().try_into().unwrap())
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_ring_half_close_allows_a_reply_larger_than_the_window() {
    use futures_util::FutureExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    run_v3_modes(require_v3_device!(ib), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        macro_rules! exchange {
            ($stream:ty, $config:expr) => {{
                let config = $config;
                let ((mut client, cp), (mut server, sp)) = tokio::try_join!(
                    <$stream>::connect(&handle, addr, config),
                    <$stream>::accept(&listener, config),
                )
                .unwrap();
                // Cancel before the progress future runs: the seal is irreversible.
                server.write_all(b"req").await.unwrap();
                assert!(server.shutdown().now_or_never().is_none());
                assert!(server.write(b"x").await.is_err());
                let cp = tokio::spawn(cp);
                let released = sp.released();
                let sp = tokio::spawn(sp);
                server.shutdown().await.unwrap();
                assert!(released.now_or_never().is_none());
                let mut request = Vec::new();
                client.read_to_end(&mut request).await.unwrap();
                assert_eq!(request, b"req");
                let reply: Vec<_> = (0..=255).collect();
                let mut output = Vec::new();
                let send = async {
                    client.write_all(&reply).await?;
                    client.shutdown().await
                };
                tokio::try_join!(send, server.read_to_end(&mut output)).unwrap();
                assert_eq!(output, reply);
                cp.await.unwrap().unwrap();
                sp.await.unwrap().unwrap();
            }};
        }
        exchange!(
            ReadRingStream,
            ReadRingConfig {
                ring_capacity: 17,
                max_message_size: 5,
                min_free_threshold: 0,
                send_pipeline: 3,
                recv_pipeline: 3,
            }
        );
        exchange!(
            RrsocketStream,
            RrsocketConfig {
                send_capacity: 4096,
                receive_capacity: 34,
                send_depth: 8,
                recv_window: 1,
            }
        );
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_rrsocket_release_drains_until_peer_eof() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    run_v3_modes(require_v3_device!(ib), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        let config = RrsocketConfig {
            send_capacity: 4096,
            receive_capacity: 34,
            send_depth: 8,
            recv_window: 1,
        };
        for explicit_shutdown in [true, false] {
            let ((mut client, cp), (mut server, sp)) = tokio::try_join!(
                RrsocketStream::connect(&handle, addr, config),
                RrsocketStream::accept(&listener, config),
            )
            .unwrap();
            let cp = tokio::spawn(cp.drain_on_release(true));
            let sp = tokio::spawn(sp);
            client.write_all(b"request").await.unwrap();
            if explicit_shutdown {
                client.shutdown().await.unwrap();
            }
            server.write_all(b"reply").await.unwrap();
            let mut prefix = [0; 2];
            client.read_exact(&mut prefix).await.unwrap();
            assert_eq!(&prefix, b"re");
            drop(client);

            let mut request = Vec::new();
            server.read_to_end(&mut request).await.unwrap();
            assert_eq!(request, b"request");
            // The abandoned partial record holds the only DATA credit.
            server.write_all(&[42; 256]).await.unwrap();
            server.shutdown().await.unwrap();
            cp.await.unwrap().unwrap();
            sp.await.unwrap().unwrap();
        }
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_rrsocket_wrapped_vectored_write_and_crossed_shutdown() {
    use std::io::IoSlice;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    run_v3_modes(require_v3_device!(ib), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        let config = RrsocketConfig {
            send_capacity: 4096,
            receive_capacity: 16384,
            send_depth: 12,
            recv_window: 16,
        };
        let ((mut client, cp), (mut server, sp)) = tokio::try_join!(
            RrsocketStream::connect(&handle, addr, config),
            RrsocketStream::accept(&listener, config),
        )
        .unwrap();
        let cp = tokio::spawn(cp);
        let sp = tokio::spawn(sp);
        let prefix = [91; 3000];
        client.write_all(&prefix).await.unwrap();
        client.flush().await.unwrap();
        // Only 1096 local bytes remain before wrap. The 2048-byte DATA
        // record must still consume one remote notification and credit.
        let a = [17; 1200];
        let b = [33; 848];
        let n = client
            .write_vectored(&[IoSlice::new(&a), IoSlice::new(&b)])
            .await
            .unwrap();
        assert_eq!(n, 2048);
        tokio::try_join!(client.shutdown(), server.shutdown()).unwrap();
        let mut received = Vec::new();
        server.read_to_end(&mut received).await.unwrap();
        assert_eq!(received, [&prefix[..], &a[..], &b[..]].concat());
        assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
        cp.await.unwrap().unwrap();
        sp.await.unwrap().unwrap();
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_ring_release_drains_partial_data_and_keeps_returning_capacity() {
    use futures_util::FutureExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    run_v3_modes(require_v3_device!(ib), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        let config = ReadRingConfig {
            ring_capacity: 17,
            max_message_size: 5,
            min_free_threshold: 0,
            send_pipeline: 3,
            recv_pipeline: 3,
        };
        let ((mut client, cd), (mut server, sd)) = tokio::try_join!(
            ReadRingStream::connect(&handle, addr, config),
            ReadRingStream::accept(&listener, config),
        )
        .unwrap();
        let mut released = std::pin::pin!(cd.released());
        let late = cd.released();
        let cd = tokio::spawn(cd);
        let sd = tokio::spawn(sd);
        client.write_all(b"last").await.unwrap();
        server.write_all(b"reply").await.unwrap();
        let (mut reader, writer) = tokio::io::split(client);
        let mut prefix = [0; 2];
        reader.read_exact(&mut prefix).await.unwrap();
        assert_eq!(&prefix, b"re");
        drop(writer);
        assert!(released.as_mut().now_or_never().is_none());
        let before = std::time::Instant::now();
        drop(reader);
        let at = released.await;
        assert!(at >= before);
        assert_eq!(late.await, at);

        let mut tail = Vec::new();
        server.read_to_end(&mut tail).await.unwrap();
        assert_eq!(tail, b"last");
        // The abandoned partial record blocks the next window until
        // the driver discards it and republishes capacity.
        server.write_all(&[42; 1024]).await.unwrap();
        drop(server);
        cd.await.unwrap().unwrap();
        sd.await.unwrap().unwrap();
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_ring_abort_after_release_interrupts_missing_fin() {
    use tokio::io::AsyncReadExt;

    run_v3_modes(require_v3_device!(ib), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        let ((client, cd), (mut server, sd)) = tokio::try_join!(
            ReadRingStream::connect(&handle, addr, Default::default()),
            ReadRingStream::accept(&listener, Default::default()),
        )
        .unwrap();
        let abort = client.abort_handle();
        drop(client);
        // Release before the first driver poll must not be lost.
        cd.released().await;
        let cd = tokio::spawn(cd);
        let sd = tokio::spawn(sd);
        assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
        assert!(!cd.is_finished());
        assert!(abort.abort());
        assert!(cd.await.unwrap().is_err());
        assert!(!abort.abort());
        assert!(sd.await.unwrap().is_err());
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_ring_write_flush_preserves_queued_data_and_fin() {
    use rdma_io::v3::stream::ring::{decode_read_token, encode_read_token};
    use rdma_io::v3::{SharedRegisteredMemory, op};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    run_v3_modes(require_v3_device!(ib), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        let raw = async {
            let prepared = listener
                .prepare_accept(QueueDepths::default())
                .await
                .unwrap();
            // Only the token gets a receive. The client's WRITE_WITH_IMM
            // will be stuck waiting for a receive when the peer aborts.
            let slot = RegisteredBuf::register(prepared.pd(), vec![0; 32]).unwrap();
            let token = prepared.try_submit(op::Recv::new(slot)).unwrap();
            let peer = prepared.establish().await.unwrap();
            let memory = SharedRegisteredMemory::register(peer.pd(), 1024).unwrap();
            let ring = peer.publish_shared(memory).unwrap();
            let control = peer
                .publish_words(RegisteredWords::register(peer.pd(), &[0; 3]).unwrap())
                .unwrap();
            let bytes = encode_read_token(ring.descriptor(), control.descriptor(), 3).unwrap();
            peer.send(RegisteredBuf::register(peer.pd(), bytes.to_vec()).unwrap())
                .await
                .0
                .unwrap();
            let (event, token) = token.await;
            event.unwrap();
            let remote = decode_read_token(token.as_slice()).unwrap().0;
            (peer, remote)
        };
        let (connected, (peer, remote)) = tokio::join!(
            ReadRingStream::connect(&handle, addr, Default::default()),
            raw,
        );
        let (mut stream, protocol) = connected.unwrap();
        // Withhold stream progress until both inbound messages and the
        // failed outbound completion can be observed on the same turn.
        let data = RegisteredBuf::register(peer.pd(), b"last".to_vec()).unwrap();
        peer.write_with_imm(data, remote, 0, 0).await.0.unwrap();
        let fin = RegisteredBuf::register(peer.pd(), vec![1]).unwrap();
        peer.send(fin).await.0.unwrap();
        stream.write_all(b"pending").await.unwrap();
        peer.abort();
        peer.retired().await.unwrap();
        assert!(matches!(
            protocol.await,
            Err(rdma_io::Error::WorkCompletion { .. })
        ));
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).await.unwrap();
        assert_eq!(bytes, b"last");
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "multi_thread", worker_threads = 2))]
async fn safe_v3_read_ring_concurrent_writes_wrap_and_final_drain() {
    use futures_util::io::{AsyncReadExt, AsyncWriteExt};

    run_v3_modes(require_v3_device!(ib), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        let a = ReadRingConfig {
            ring_capacity: 127,
            max_message_size: 7,
            min_free_threshold: 2,
            send_pipeline: 3,
            recv_pipeline: 5,
        };
        let b = ReadRingConfig {
            ring_capacity: 97,
            max_message_size: 11,
            send_pipeline: 5,
            recv_pipeline: 3,
            ..a
        };
        let ((client, cp), (server, sp)) = tokio::try_join!(
            ReadRingStream::connect(&handle, addr, a),
            ReadRingStream::accept(&listener, b),
        )
        .unwrap();
        let cp = tokio::spawn(cp);
        let sp = tokio::spawn(sp);
        let (mut cr, mut cw) = client.split();
        let (mut sr, mut sw) = server.split();
        let outbound: Vec<_> = (0..=255u8).cycle().take(4097).collect();
        let inbound: Vec<_> = outbound.iter().rev().copied().collect();
        // Cross the advertised notification windows before either application reads.
        let sent = (b.recv_pipeline + 1) * a.max_message_size;
        let replied = (a.recv_pipeline + 1) * b.max_message_size;
        tokio::try_join!(
            cw.write_all(&outbound[..sent]),
            sw.write_all(&inbound[..replied])
        )
        .unwrap();
        tokio::try_join!(cw.flush(), sw.flush()).unwrap();
        let mut received = vec![0; outbound.len()];
        let mut echoed = vec![0; inbound.len()];
        tokio::try_join!(
            cw.write_all(&outbound[sent..]),
            sw.write_all(&inbound[replied..]),
            sr.read_exact(&mut received),
            cr.read_exact(&mut echoed),
        )
        .unwrap();
        assert_eq!(received, outbound);
        assert_eq!(echoed, inbound);
        sw.flush().await.unwrap();
        cw.write_all(b"last").await.unwrap();
        cw.close().await.unwrap();
        cw.close().await.unwrap();
        sw.close().await.unwrap();
        cp.await.unwrap().unwrap();
        sp.await.unwrap().unwrap();
        let mut tail = Vec::new();
        sr.read_to_end(&mut tail).await.unwrap();
        assert_eq!(tail, b"last");
        assert_eq!(cr.read(&mut [0]).await.unwrap(), 0);
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_read_ring_raw_peer_and_head_publication() {
    use futures_util::FutureExt;
    use rdma_io::v3::stream::ring::{decode_read_token, encode_read_token};
    use rdma_io::v3::{RecvEvent, SharedRegisteredMemory, op};
    use std::io::IoSlice;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    run_v3_modes(require_v3_device!(ib), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        let config = ReadRingConfig {
            ring_capacity: 12,
            max_message_size: 5,
            min_free_threshold: 0,
            ..Default::default()
        };
        let raw = async {
            let prepared = listener
                .prepare_accept(QueueDepths::default())
                .await
                .unwrap();
            assert_eq!(prepared.capabilities().unwrap().read_capacity, 0);
            let slot = RegisteredBuf::register(prepared.pd(), vec![0; 32]).unwrap();
            let token = prepared.try_submit(op::Recv::new(slot)).unwrap();
            let peer = prepared.establish().await.unwrap();
            assert!(peer.capabilities().unwrap().read_capacity > 0);
            let grant = peer
                .publish_shared(SharedRegisteredMemory::register(peer.pd(), 12).unwrap())
                .unwrap();
            let control = peer
                .publish_words(RegisteredWords::register(peer.pd(), &[0; 3]).unwrap())
                .unwrap();
            assert!(control.reclaim().await.is_err());
            assert_eq!(peer.outstanding_exports(), 2);
            let payload = encode_read_token(grant.descriptor(), control.descriptor(), 4).unwrap();
            peer.send(RegisteredBuf::register(peer.pd(), payload.to_vec()).unwrap())
                .await
                .0
                .unwrap();
            let (event, token) = token.await;
            assert_eq!(event.unwrap(), RecvEvent::Message { len: 32, imm: None });
            let (remote, remote_control, window) = decode_read_token(token.as_slice()).unwrap();
            assert_eq!(usize::from(window), config.recv_pipeline);
            (peer, grant, control, remote, remote_control)
        };
        let (connected, (peer, grant, control, remote, remote_control)) =
            tokio::join!(ReadRingStream::connect(&handle, addr, config), raw);
        let (mut stream, protocol) = connected.unwrap();
        let receive = || {
            let slot = RegisteredBuf::register(peer.pd(), vec![0]).unwrap();
            peer.try_submit(op::Recv::new(slot)).unwrap()
        };
        let first = receive();
        let second = receive();
        let slices = [IoSlice::new(b"ab"), IoSlice::new(b"cdef")];
        assert_eq!(stream.write_vectored(&slices).await.unwrap(), 5);
        // Do not drive protocol progress yet: the proactive head READ cannot
        // have been collected. The cached peer space still admits a WRITE.
        assert_eq!(stream.write(b"fgh").await.unwrap(), 3);
        assert!(stream.write(b"lost").now_or_never().is_none());
        let protocol = tokio::spawn(protocol);
        stream.flush().await.unwrap();
        assert_eq!(
            first.await.0.unwrap(),
            RecvEvent::RemoteWrite { len: 5, imm: 0 }
        );
        assert_eq!(
            second.await.0.unwrap(),
            RecvEvent::RemoteWrite { len: 3, imm: 5 }
        );
        let mut dst = [0; 8];
        grant.read_into(0, &mut dst).unwrap();
        assert_eq!(&dst, b"abcdefgh");

        let data = RegisteredBuf::register(peer.pd(), b"reply".to_vec()).unwrap();
        peer.write_with_imm(data, remote, 0, 0).await.0.unwrap();
        stream.read_exact(&mut dst[..2]).await.unwrap();
        assert_eq!(read_control(&peer, remote_control, 0).await, 0);
        assert_eq!(read_control(&peer, remote_control, 4).await, 1);
        stream.read_exact(&mut dst[2..5]).await.unwrap();
        assert_eq!(&dst[..5], b"reply");
        assert_eq!(read_control(&peer, remote_control, 0).await, 5);
        assert_eq!(read_control(&peer, remote_control, 8).await, 0);

        let pad = receive();
        let wrapped = receive();
        control.store(0, 8).unwrap();
        stream.write_all(b"12345").await.unwrap();
        assert_eq!(
            pad.await.0.unwrap(),
            RecvEvent::RemoteWrite { len: 0, imm: 8 }
        );
        assert_eq!(
            wrapped.await.0.unwrap(),
            RecvEvent::RemoteWrite { len: 5, imm: 0 }
        );
        grant.read_into(0, &mut dst[..5]).unwrap();
        assert_eq!(&dst[..5], b"12345");
        // Offset 1 is inside a posted record, never a valid head.
        control.store(0, 1).unwrap();
        assert!(stream.write(b"wrong").await.is_err());
        assert!(protocol.await.unwrap().is_err());
        peer.closed().await;
        let id = control.id();
        drop(control);
        peer.reclaim_words(id).await.unwrap();
        assert!(peer.reclaim_words(id).await.is_err());
        grant.reclaim().await.unwrap();
        assert_eq!(peer.outstanding_exports(), 0);
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_ring_caller_timeout_and_invalid_token() {
    use rdma_io::Error;
    use rdma_io::v3::op;

    run_v3_modes(require_v3_device!(ib), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        for (tag, reply) in [(8, false), (8, true)] {
            let peer = async {
                let prepared = listener
                    .prepare_accept(QueueDepths::default())
                    .await
                    .unwrap();
                let slot = RegisteredBuf::register(prepared.pd(), vec![0; 32]).unwrap();
                let recv = prepared.try_submit(op::Recv::new(slot)).unwrap();
                let peer = prepared.establish().await.unwrap();
                let (event, mut token) = recv.await;
                assert_eq!(
                    event.unwrap(),
                    rdma_io::v3::RecvEvent::Message { len: 32, imm: None }
                );
                assert_eq!(token.as_slice()[0], tag);
                if reply {
                    token.as_mut_slice()[..4].copy_from_slice(&[tag - 2, 0, 0, 0]);
                    peer.send(token).await.0.unwrap();
                }
                peer.closed().await;
            };
            let setup = async {
                ReadRingStream::connect(&handle, addr, ReadRingConfig::default())
                    .await
                    .map(drop)
            };
            let (result, ()) = tokio::join!(
                tokio::time::timeout(Duration::from_millis(500), setup),
                peer
            );
            if reply {
                assert!(matches!(result, Ok(Err(Error::ConnectionFault(_)))));
            } else {
                assert!(result.is_err());
            }
        }
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_ring_progress_drop_and_setup_limits() {
    use futures_util::FutureExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let ctx = require_v3_device!();
    let immediate = ctx.transport_type() == Some(rdma_io_sys::IBV_TRANSPORT_IB);
    run_v3_modes(ctx, async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        let read = ReadRingConfig::default();
        for invalid in [
            ReadRingConfig {
                recv_pipeline: usize::from(u16::MAX) + 1,
                ..read
            },
            ReadRingConfig {
                send_pipeline: i32::MAX as usize,
                ..read
            },
        ] {
            assert!(matches!(
                ReadRingStream::connect(&handle, addr, invalid).await,
                Err(rdma_io::Error::InvalidArg(_))
            ));
        }
        if !immediate {
            assert!(matches!(
                retry_addr_in_use("v3 read-ring connect", || ReadRingStream::connect(
                    &handle, addr, read
                ))
                .await,
                Err(rdma_io::Error::InvalidArg(_))
            ));
        } else {
            let ((mut client, cp), (mut server, sp)) = tokio::try_join!(
                ReadRingStream::connect(&handle, addr, read),
                ReadRingStream::accept(&listener, read)
            )
            .unwrap();
            let mut byte = [0];
            assert!(client.read(&mut byte).now_or_never().is_none());
            drop(cp);
            assert!(client.read(&mut byte).await.is_err());
            assert!(client.write(b"x").await.is_err());
            assert!(sp.await.is_err());
            assert_eq!(
                server.read(&mut byte).await.unwrap_err().kind(),
                std::io::ErrorKind::UnexpectedEof
            );
        }
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}
