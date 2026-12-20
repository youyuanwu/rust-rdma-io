use super::*;
use rdma_io::v3::stream::{SendRecvConfig, SendRecvStream};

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
        let (event, mut buf) = second.await;
        assert_eq!(event.unwrap(), RecvEvent::Message { len: 1, imm: None });
        assert_eq!(buf.as_slice(), b"f");

        buf.set_len(0).unwrap();
        let (result, mut buf) = peer.send(buf).await;
        result.unwrap();
        buf.as_mut_slice()[..5].copy_from_slice(b"reply");
        buf.set_len(5).unwrap();
        peer.send(buf).await.0.unwrap();
        peer.close().await.unwrap();
        stream.read_exact(&mut byte).await.unwrap();
        assert_eq!(&byte, b"r");
        let mut rest = Vec::new();
        stream.read_to_end(&mut rest).await.unwrap();
        assert_eq!(rest, b"eply");
        assert_eq!(stream.read(&mut byte).await.unwrap(), 0);
        assert_eq!(
            stream.write(b"x").await.unwrap_err().kind(),
            std::io::ErrorKind::BrokenPipe
        );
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
        sw.flush().await.unwrap();
        cw.write_all(b"end").await.unwrap();
        cw.close().await.unwrap();
        cw.close().await.unwrap();
        assert!(cw.write(b"again").await.is_err());
        let mut tail = Vec::new();
        sr.read_to_end(&mut tail).await.unwrap();
        assert_eq!(tail, b"end");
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
