//! Safe API (rdma-io) integration tests against software RDMA devices (siw/rxe).

use rdma_io::device;
use rdma_io::mr::AccessFlags;
use rdma_io::qp::QpInitAttr;
use rdma_io::v3::stream::{
    CreditRingConfig, CreditRingStream, ReadRingConfig, ReadRingStream, SendRecvConfig,
    SendRecvStream,
};
use rdma_io::v3::{
    CompletionMode, ConnectionOptions, DriverHandle, PoolConfig, QueueDepths, QueuePair, RdmaBuf,
    RdmaBufMut, RdmaDriver, ReceivedBuf, RegisteredBuf, RegisteredBufPool, TokioReactor,
};
use rdma_io::wc::WorkCompletion;
use rdma_io::wr::QpType;
use rdma_io_tests::test_helpers::retry_addr_in_use;
use rdma_io_tests::{require_software_rdma, require_v3_device};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

/// Open a software RDMA device (siw or rxe), preferring siw0/rxe0.
fn require_rdma_device() -> Arc<rdma_io::device::Context> {
    let ctx = device::open_device_by_name("siw0")
        .or_else(|_| device::open_device_by_name("rxe0"))
        .or_else(|_| device::open_first_device())
        .expect("No RDMA device available");
    Arc::new(ctx)
}

#[test_log::test]
fn safe_device_enumeration() {
    let devs = device::devices().expect("devices() failed");
    assert!(!devs.is_empty(), "No RDMA devices found");
    for d in &devs {
        println!("Device: {} (guid={:#x})", d.name(), d.guid());
    }
}

#[test_log::test]
fn safe_open_device() {
    require_software_rdma!();
    let ctx = require_rdma_device();
    let attr = ctx.query_device().expect("query_device failed");
    println!(
        "max_qp={}, max_cq={}, max_mr={}",
        attr.max_qp, attr.max_cq, attr.max_mr
    );
    assert!(attr.max_qp > 0);
}

#[test_log::test]
fn safe_query_port() {
    require_software_rdma!();
    let ctx = require_rdma_device();
    let port_attr = ctx.query_port(1).expect("query_port failed");
    println!("port state={}, lid={}", port_attr.state, port_attr.lid);
}

#[test_log::test]
fn safe_query_gid() {
    require_software_rdma!();
    let ctx = require_rdma_device();
    let gid = ctx.query_gid(1, 0).expect("query_gid failed");
    let raw = unsafe { gid.raw };
    println!("GID[0] = {:02x?}", raw);
}

#[test_log::test]
fn safe_pd_lifecycle() {
    require_software_rdma!();
    let ctx = require_rdma_device();
    let pd = ctx.alloc_pd().expect("alloc_pd failed");
    assert!(!pd.as_raw().is_null());
    // PD is dropped here — RAII dealloc
}

#[test_log::test]
fn safe_cq_lifecycle() {
    require_software_rdma!();
    let ctx = require_rdma_device();
    let cq = ctx.create_cq(32).expect("create_cq failed");
    assert!(!cq.as_raw().is_null());

    // Poll empty CQ should return 0.
    let mut wcs = [WorkCompletion::default(); 4];
    let n = cq.poll(&mut wcs).expect("poll failed");
    assert_eq!(n, 0, "Expected 0 completions on empty CQ");
}

#[test_log::test]
fn safe_mr_borrowed() {
    require_software_rdma!();
    let ctx = require_rdma_device();
    let pd = ctx.alloc_pd().unwrap();
    let mut buf = vec![0u8; 4096];
    let mr = pd
        .reg_mr(
            &mut buf,
            AccessFlags::LOCAL_WRITE | AccessFlags::REMOTE_READ,
        )
        .expect("reg_mr failed");
    assert!(mr.lkey() != 0);
    assert!(mr.rkey() != 0);
    assert_eq!(mr.length(), 4096);
    println!("Borrowed MR: lkey={}, rkey={}", mr.lkey(), mr.rkey());
}

#[test_log::test]
fn safe_mr_owned() {
    require_software_rdma!();
    let ctx = require_rdma_device();
    let pd = ctx.alloc_pd().unwrap();
    let buf = vec![42u8; 2048];
    let mr = pd
        .reg_mr_owned(buf, AccessFlags::LOCAL_WRITE)
        .expect("reg_mr_owned failed");
    assert!(mr.lkey() != 0);
    assert_eq!(mr.as_slice().len(), 2048);
    assert_eq!(mr.as_slice()[0], 42);
}

#[test_log::test]
fn safe_v3_registered_buffers() {
    let pd = require_v3_device!().alloc_pd().unwrap();
    let mut bytes = Vec::with_capacity(4096);
    bytes.extend_from_slice(b"hello");
    let address = bytes.as_ptr();
    let direct = RegisteredBuf::register(&pd, bytes).unwrap();
    assert_eq!(direct.as_slice().as_ptr(), address);
    assert_eq!(direct.as_slice(), b"hello");
    assert_eq!(direct.capacity(), 5);
    drop(direct);

    let pool = RegisteredBufPool::new(
        &pd,
        PoolConfig {
            buffer_size: 64,
            buffer_count: 2,
        },
    )
    .unwrap();
    let weak_pd = Arc::downgrade(&pd);
    let mut first = pool.try_acquire().unwrap();
    let mut second = pool.try_acquire().unwrap();
    assert_eq!(pool.available(), 0);
    drop(pd);
    drop(pool);
    assert!(weak_pd.upgrade().is_some());
    let writer = std::thread::spawn(move || {
        second.as_mut_slice().fill(2);
        second.slice(..)
    });
    first.as_mut_slice().fill(1);
    let second = writer.join().unwrap();
    assert_eq!(second.as_slice(), &[2; 64]);
    drop(second);
    assert_eq!(first.slice(..).as_slice(), &[1; 64]);
    assert!(weak_pd.upgrade().is_none());
}

#[test_log::test]
fn safe_v3_view_holds_slot_and_preserves_parent_length() {
    let pd = require_v3_device!().alloc_pd().unwrap();
    let pool = RegisteredBufPool::new(
        &pd,
        PoolConfig {
            buffer_size: 8,
            buffer_count: 1,
        },
    )
    .unwrap();
    let mut buf = pool.try_acquire().unwrap();
    buf.as_mut_slice().copy_from_slice(b"abcdefgh");
    buf.set_len(6).unwrap();
    let mut view = buf.slice(2..=5);
    assert_eq!(view.as_slice(), b"cdef");
    view.as_mut_slice().copy_from_slice(b"1234");
    view.set_len(2).unwrap();
    assert!(view.set_len(5).is_err());
    assert_eq!(view.as_slice(), b"12");
    assert!(matches!(
        pool.try_acquire(),
        Err(rdma_io::Error::WouldBlock)
    ));
    let buf = view.into_inner();
    assert_eq!(buf.as_slice(), b"ab1234");
    drop(buf);
    let next = pool.try_acquire().unwrap();
    assert!(next.is_empty());
    assert_eq!(next.capacity(), 8);
}

async fn listen_v3(handle: &DriverHandle) -> rdma_io::v3::Listener {
    use rdma_io_tests::test_helpers::bind_addr;

    retry_addr_in_use("v3 listener bind", || handle.listen(bind_addr()))
        .await
        .expect("CM listener bind failed")
}

async fn connect_v3(handle: &DriverHandle, addr: SocketAddr) -> rdma_io::Result<QueuePair> {
    retry_addr_in_use("v3 connect", || handle.connect(addr)).await
}

const SHARED_FD: CompletionMode = CompletionMode::SharedFd(QueueDepths {
    send: 256,
    recv: 256,
});
const V3_MODES: [CompletionMode; 3] = [CompletionMode::Fd, SHARED_FD, CompletionMode::BusyPoll];

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_resolved_context_survives_probe_and_device_list_drop() {
    use rdma_io_tests::test_helpers::{bind_addr, connect_addr_for};

    let selected = require_v3_device!();
    let addr = connect_addr_for(Some(bind_addr()));
    let ctx = rdma_io::v3::resolve_context(&TokioReactor, addr)
        .await
        .unwrap();
    assert!(selected.ptr_eq(&ctx));
    drop(selected);
    let pd = ctx.alloc_pd().unwrap();
    let _buf = RegisteredBuf::register(&pd, vec![0; 8]).unwrap();
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_cm_send_recv_echo() {
    use futures_util::FutureExt;
    use rdma_io::v3::{CloseReason, PostError, RecvEvent, op};
    use rdma_io_tests::test_helpers::connect_addr_for;

    let ctx = require_v3_device!();
    for mode in V3_MODES {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (handle, driver) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .completion_mode(mode)
                .build(ctx.clone())
                .unwrap();
            let progress = tokio::spawn(driver.run());
            let listener = listen_v3(&handle).await;
            let addr = connect_addr_for(Some(listener.local_addr()));
            let outgoing = retry_addr_in_use("v3 preposted connect", || async {
                let client = handle.prepare_connect(addr, QueueDepths::default()).await?;
                let response = RegisteredBuf::register(client.pd(), vec![0; 64])?;
                let response = client.try_submit(op::Recv::new(response)).unwrap();
                Ok((client.establish().await?, response))
            });
            let incoming = async {
                let server = listener.prepare_accept(QueueDepths::default()).await?;
                let request = RegisteredBuf::register(server.pd(), vec![0; 64])?;
                let request = server.try_submit(op::Recv::new(request)).unwrap();
                Ok::<_, rdma_io::Error>((server.establish().await?, request))
            };
            let ((client, response), (server, request)) =
                tokio::try_join!(outgoing, incoming).unwrap();
            assert!(matches!(
                client.recv().await,
                Err(rdma_io::Error::InvalidArg(_))
            ));
            let payload = RegisteredBuf::register(client.pd(), b"ping".to_vec()).unwrap();
            let Err(PostError::Rejected(rdma_io::Error::InvalidArg(_), unposted)) =
                server.try_submit(op::Send::new(payload))
            else {
                panic!("a buffer from the wrong PD must be returned");
            };
            let (sent, payload) = client.send(unposted.into_inner()).await;
            sent.unwrap();
            let (event, data) = request.await;
            assert_eq!(event.unwrap(), RecvEvent::Message { len: 4, imm: None });
            assert_eq!(data.as_slice(), b"ping");
            let (sent, data) = server.submit(op::Send::new(data)).await;
            sent.unwrap();
            let (event, reply) = response.await;
            event.unwrap();
            assert_eq!(reply.as_slice(), b"ping");

            // Keep a second connection live through the first one's disconnect.
            let (other, peer) =
                tokio::try_join!(connect_v3(&handle, addr), listener.accept()).unwrap();
            drop(listener);
            let (closed, observed) = tokio::join!(client.close(), server.closed());
            closed.unwrap();
            assert_eq!(observed, CloseReason::PeerDisconnected);
            assert_eq!(server.close_reason(), Some(observed));
            assert_eq!(client.closed().await, CloseReason::LocalClose);
            let (result, payload) = client.send(payload).await;
            assert!(result.is_err());
            assert_eq!(payload.as_slice(), b"ping");
            let (result, _) = server.recv_into(data).await;
            assert!(result.is_err());
            assert_eq!(other.close_reason(), None);
            let buf = RegisteredBuf::register(peer.pd(), vec![0; 16]).unwrap();
            let msg = RegisteredBuf::register(other.pd(), b"live".to_vec()).unwrap();
            let ((received, buf), (sent, _)) =
                tokio::join!(biased; peer.recv_into(buf), other.send(msg));
            sent.unwrap();
            received.unwrap();
            assert_eq!(buf.as_slice(), b"live");
            // Cancel one graceful waiter and override the still-pending close
            // from another handle before the single-thread driver runs again.
            let clone = other.clone();
            assert!(clone.close().now_or_never().is_none());
            let mut closing = Box::pin(other.close());
            assert!(closing.as_mut().now_or_never().is_none());
            clone.abort();
            assert!(closing.await.is_err());
            assert_eq!(other.closed().await, CloseReason::LocalAbort);
            assert!(other.close().await.is_err());
            handle.abort();
            progress.await.unwrap().unwrap();
        })
        .await
        .unwrap_or_else(|_| panic!("{mode:?} CM echo timed out"));
    }
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_shared_close_delivers_receives_beyond_one_batch() {
    use rdma_io_tests::test_helpers::connect_addr_for;

    let ctx = require_v3_device!();
    for mode in [SHARED_FD, CompletionMode::BusyPoll] {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (tx, sender) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .build(ctx.clone())
                .unwrap();
            let send_task = tokio::spawn(sender.run());
            let (rx, receiver) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .completion_mode(mode)
                .build(ctx.clone())
                .unwrap();
            let mut progress = std::pin::pin!(receiver.run());
            let setup = async {
                let listener = listen_v3(&rx).await;
                let addr = connect_addr_for(Some(listener.local_addr()));
                let mut pairs = Vec::new();
                let options = ConnectionOptions::default().receive_pool(PoolConfig {
                    buffer_count: 16,
                    buffer_size: 8,
                });
                for _ in 0..5 {
                    pairs.push(
                        tokio::try_join!(connect_v3(&tx, addr), listener.accept_with(options),)
                            .unwrap(),
                    );
                }
                pairs
            };
            let pairs = tokio::select! {
                exit = &mut progress => panic!("receiver exited during setup: {exit:?}"),
                pairs = setup => pairs,
            };
            // Pause only the receiving driver. Four QPs fill its first sweep;
            // the last QP has one successful receive followed by unused slots.
            for (index, (client, _)) in pairs.iter().enumerate() {
                let mut buf = RegisteredBuf::register(client.pd(), vec![index as u8]).unwrap();
                for _ in 0..if index == 4 { 1 } else { 16 } {
                    let (result, returned) = client.send(buf).await;
                    result.unwrap();
                    buf = returned;
                }
            }
            rx.shutdown();
            progress.await.unwrap();
            let last = &pairs.last().unwrap().1;
            assert_eq!(last.recv().await.unwrap().as_slice(), &[4]);
            use futures_util::StreamExt;
            assert!(last.receives().next().await.is_none());
            tx.shutdown();
            send_task.await.unwrap().unwrap();
        })
        .await
        .unwrap_or_else(|_| panic!("{mode:?} shared receive drain timed out"));
    }
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_driver_abort_overrides_pending_disconnect() {
    use futures_util::FutureExt;
    use rdma_io::v3::CloseReason;
    use rdma_io_tests::test_helpers::connect_addr_for;

    let ctx = require_v3_device!();
    for mode in V3_MODES {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (peer, server) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .build(ctx.clone())
                .unwrap();
            let server_task = tokio::spawn(server.run());
            let listener = listen_v3(&peer).await;
            let addr = connect_addr_for(Some(listener.local_addr()));
            let (handle, driver) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .completion_mode(mode)
                .build(ctx.clone())
                .unwrap();
            let mut progress = std::pin::pin!(driver.run());
            let setup =
                async { tokio::try_join!(connect_v3(&handle, addr), listener.accept()).unwrap() };
            let (client, remote) = tokio::select! {
                exit = &mut progress => panic!("client driver exited: {exit:?}"),
                pair = setup => pair,
            };
            let mut close = std::pin::pin!(client.close());
            assert!(close.as_mut().now_or_never().is_none());
            // Initiate disconnect but do not let the client consume its event.
            assert!(progress.as_mut().now_or_never().is_none());
            assert_eq!(remote.closed().await, CloseReason::PeerDisconnected);
            assert_eq!(client.close_reason(), None);
            handle.abort();
            progress.await.unwrap();
            assert!(close.await.is_err());
            assert_eq!(client.closed().await, CloseReason::LocalAbort);
            peer.shutdown();
            server_task.await.unwrap().unwrap();
        })
        .await
        .unwrap_or_else(|_| panic!("{mode:?} disconnect timed out"));
    }
}

async fn managed_pair(
    handle: &DriverHandle,
    client: usize,
    server: usize,
) -> (QueuePair, QueuePair) {
    use rdma_io_tests::test_helpers::connect_addr_for;

    let listener = listen_v3(handle).await;
    let addr = connect_addr_for(Some(listener.local_addr()));
    let options = |buffer_count| {
        ConnectionOptions::default().receive_pool(PoolConfig {
            buffer_size: 64,
            buffer_count,
        })
    };
    tokio::try_join!(
        retry_addr_in_use("v3 managed connect", || handle
            .connect_with(addr, options(client))),
        listener.accept_with(options(server)),
    )
    .unwrap()
}

async fn explicit_pair(handle: &DriverHandle) -> (QueuePair, QueuePair) {
    use rdma_io_tests::test_helpers::connect_addr_for;

    let listener = listen_v3(handle).await;
    let addr = connect_addr_for(Some(listener.local_addr()));
    tokio::try_join!(connect_v3(handle, addr), listener.accept()).unwrap()
}

async fn run_v3_modes(
    ctx: Arc<device::Context>,
    case: impl AsyncFn(DriverHandle, tokio::task::JoinHandle<rdma_io::Result<()>>),
) {
    for mode in V3_MODES {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (handle, driver) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .completion_mode(mode)
                .build(ctx.clone())
                .unwrap();
            case(handle, tokio::spawn(driver.run())).await;
        })
        .await
        .unwrap_or_else(|_| panic!("{mode:?} test timed out"));
    }
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_managed_disconnect_preserves_final_message() {
    use rdma_io::v3::CloseReason;

    run_v3_modes(require_v3_device!(), async |handle, progress| {
        let (sender, receiver) = managed_pair(&handle, 2, 2).await;
        let buf = RegisteredBuf::register(sender.pd(), b"last".to_vec()).unwrap();
        sender.send(buf).await.0.unwrap();
        sender.close().await.unwrap();
        assert_eq!(receiver.closed().await, CloseReason::PeerDisconnected);
        assert_eq!(receiver.recv().await.unwrap().as_slice(), b"last");
        assert!(receiver.recv().await.is_err());
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_stream_plain_send_wire_and_cancellation() {
    use futures_util::FutureExt;
    use rdma_io::v3::{RecvEvent, op};
    use rdma_io_tests::test_helpers::connect_addr_for;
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
    use rdma_io_tests::test_helpers::connect_addr_for;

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
    use rdma_io_tests::test_helpers::connect_addr_for;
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
    use rdma_io_tests::test_helpers::connect_addr_for;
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

#[test_log::test(tokio::test(flavor = "multi_thread", worker_threads = 2))]
async fn safe_v3_read_ring_concurrent_writes_wrap_and_final_drain() {
    use futures_util::io::{AsyncReadExt, AsyncWriteExt};
    use rdma_io_tests::test_helpers::connect_addr_for;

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
        // More doorbells than either RQ, before either application reads.
        let outbound: Vec<_> = (0..=255u8).cycle().take(4097).collect();
        let inbound: Vec<_> = outbound.iter().rev().copied().collect();
        tokio::try_join!(cw.write_all(&outbound[..77]), sw.write_all(&inbound[..77])).unwrap();
        let mut received = vec![0; outbound.len()];
        let mut echoed = vec![0; inbound.len()];
        tokio::try_join!(
            cw.write_all(&outbound[77..]),
            sw.write_all(&inbound[77..]),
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
        cp.await.unwrap().unwrap();
        sp.await.unwrap().unwrap();
        let mut tail = Vec::new();
        sr.read_to_end(&mut tail).await.unwrap();
        assert_eq!(tail, b"last");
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
    use rdma_io_tests::test_helpers::connect_addr_for;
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
            let head = peer.publish_u32(0).unwrap();
            assert!(head.reclaim().await.is_err());
            assert_eq!(peer.outstanding_exports(), 2);
            let payload = encode_read_token(grant.descriptor(), head.descriptor()).unwrap();
            peer.send(RegisteredBuf::register(peer.pd(), payload.to_vec()).unwrap())
                .await
                .0
                .unwrap();
            let (event, token) = token.await;
            assert_eq!(event.unwrap(), RecvEvent::Message { len: 32, imm: None });
            let (remote, remote_head) = decode_read_token(token.as_slice()).unwrap();
            (peer, grant, head, remote, remote_head)
        };
        let (connected, (peer, grant, head, remote, remote_head)) =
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
            RecvEvent::RemoteWrite { len: 5, imm: 5 }
        );
        assert_eq!(
            second.await.0.unwrap(),
            RecvEvent::RemoteWrite {
                len: 3,
                imm: (5 << 16) | 3
            }
        );
        let mut dst = [0; 8];
        grant.read_into(0, &mut dst).unwrap();
        assert_eq!(&dst, b"abcdefgh");

        let data = RegisteredBuf::register(peer.pd(), b"reply".to_vec()).unwrap();
        peer.write_with_imm(data, remote, 0, 5).await.0.unwrap();
        let sample = RegisteredBuf::register(peer.pd(), vec![0; 4]).unwrap();
        stream.read_exact(&mut dst[..2]).await.unwrap();
        let (result, sample) = peer.read(sample, remote_head, 0).await;
        result.unwrap();
        assert_eq!(sample.as_slice(), 0u32.to_ne_bytes());
        stream.read_exact(&mut dst[2..5]).await.unwrap();
        assert_eq!(&dst[..5], b"reply");
        let (result, sample) = peer.read(sample, remote_head, 0).await;
        result.unwrap();
        assert_eq!(sample.as_slice(), 5u32.to_ne_bytes());

        let pad = receive();
        let wrapped = receive();
        head.store(8);
        stream.write_all(b"12345").await.unwrap();
        assert_eq!(
            pad.await.0.unwrap(),
            RecvEvent::RemoteWrite {
                len: 0,
                imm: 8 << 16
            }
        );
        assert_eq!(
            wrapped.await.0.unwrap(),
            RecvEvent::RemoteWrite { len: 5, imm: 5 }
        );
        grant.read_into(0, &mut dst[..5]).unwrap();
        assert_eq!(&dst[..5], b"12345");
        // Offset 1 is inside a posted record, never a valid head.
        head.store(1);
        assert!(stream.write(b"wrong").await.is_err());
        assert!(protocol.await.unwrap().is_err());
        peer.closed().await;
        let id = head.id();
        drop(head);
        peer.reclaim_u32(id).await.unwrap();
        assert!(peer.reclaim_u32(id).await.is_err());
        grant.reclaim().await.unwrap();
        assert_eq!(peer.outstanding_exports(), 0);
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "multi_thread", worker_threads = 2))]
async fn safe_v3_credit_ring_bidirectional_wrap_and_final_drain() {
    use futures_util::io::{AsyncReadExt, AsyncWriteExt};
    use rdma_io_tests::test_helpers::connect_addr_for;

    run_v3_modes(require_v3_device!(ib), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        let a = CreditRingConfig {
            ring_capacity: 17,
            max_message_size: 7,
            send_window: 2,
            recv_window: 1,
        };
        let b = CreditRingConfig {
            ring_capacity: 13,
            send_window: 1,
            recv_window: 2,
            ..a
        };
        let ((client, cp), (server, sp)) = tokio::try_join!(
            CreditRingStream::connect(&handle, addr, a),
            CreditRingStream::accept(&listener, b),
        )
        .unwrap();
        let cp = tokio::spawn(cp);
        let sp = tokio::spawn(sp);
        let (mut cr, mut cw) = client.split();
        let (mut sr, mut sw) = server.split();
        let outbound: Vec<_> = (0..=255u8).cycle().take(1025).collect();
        let inbound: Vec<_> = outbound.iter().rev().copied().collect();
        let mut received = vec![0; outbound.len()];
        let mut echoed = vec![0; inbound.len()];
        tokio::try_join!(
            cw.write_all(&outbound),
            sw.write_all(&inbound),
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
        assert!(cw.write(b"closed").await.is_err());
        cp.await.unwrap().unwrap();
        sp.await.unwrap().unwrap();
        let mut tail = Vec::new();
        sr.read_to_end(&mut tail).await.unwrap();
        assert_eq!(tail, b"last");
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_credit_ring_raw_peer_and_cancellation() {
    use futures_util::FutureExt;
    use rdma_io::v3::stream::ring::{decode_credit_token, encode_credit_token};
    use rdma_io::v3::{RecvEvent, SharedRegisteredMemory, op};
    use rdma_io_tests::test_helpers::connect_addr_for;
    use std::io::IoSlice;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    run_v3_modes(require_v3_device!(ib), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        let config = CreditRingConfig {
            ring_capacity: 8,
            max_message_size: 5,
            send_window: 2,
            recv_window: 1,
        };
        let raw = async {
            let prepared = listener
                .prepare_accept(QueueDepths::default())
                .await
                .unwrap();
            let slot = RegisteredBuf::register(prepared.pd(), vec![0; 20]).unwrap();
            let token = prepared.try_submit(op::Recv::new(slot)).unwrap();
            let peer = prepared.establish().await.unwrap();
            let memory = SharedRegisteredMemory::register(peer.pd(), 8).unwrap();
            let grant = peer.publish_shared(memory).unwrap();
            let payload = encode_credit_token(grant.descriptor()).unwrap();
            let send = RegisteredBuf::register(peer.pd(), payload.to_vec()).unwrap();
            peer.send(send).await.0.unwrap();
            let (event, token) = token.await;
            assert_eq!(event.unwrap(), RecvEvent::Message { len: 20, imm: None });
            let remote = decode_credit_token(token.as_slice()).unwrap();
            (peer, grant, remote, token)
        };
        let (connected, (peer, grant, remote, slot)) =
            tokio::join!(CreditRingStream::connect(&handle, addr, config), raw);
        let (mut stream, protocol) = connected.unwrap();
        let protocol = tokio::spawn(protocol);
        let first = peer.try_submit(op::Recv::new(slot)).unwrap();
        let slices = [IoSlice::new(b"ab"), IoSlice::new(b"cdef")];
        assert_eq!(stream.write_vectored(&slices).await.unwrap(), 5);
        assert!(stream.flush().now_or_never().is_none());
        stream.flush().await.unwrap();
        let (event, slot) = first.await;
        assert_eq!(event.unwrap(), RecvEvent::RemoteWrite { len: 5, imm: 5 });
        let mut dst = [0; 5];
        grant.read_into(0, &mut dst).unwrap();
        assert_eq!(&dst, b"abcde");
        let second = peer.try_submit(op::Recv::new(slot)).unwrap();
        stream.write_all(b"f").await.unwrap();
        let (event, slot) = second.await;
        assert_eq!(
            event.unwrap(),
            RecvEvent::RemoteWrite {
                len: 1,
                imm: (5 << 16) | 1
            }
        );
        assert!(stream.write(b"lost").now_or_never().is_none());
        assert!(stream.read(&mut dst).now_or_never().is_none());
        let credit = peer.try_submit(op::Recv::new(slot)).unwrap();
        let data = RegisteredBuf::register(peer.pd(), b"reply".to_vec()).unwrap();
        peer.write_with_imm(data, remote, 0, 5).await.0.unwrap();
        stream.read_exact(&mut dst[..2]).await.unwrap();
        let mut credit = Box::pin(credit);
        assert!(credit.as_mut().now_or_never().is_none());
        stream.read_exact(&mut dst[2..]).await.unwrap();
        assert_eq!(&dst, b"reply");
        let (event, slot) = credit.await;
        assert_eq!(
            event.unwrap(),
            RecvEvent::Message {
                len: 0,
                imm: Some(1)
            }
        );
        let padding = peer.try_submit(op::Recv::new(slot)).unwrap();
        let slot = RegisteredBuf::register(peer.pd(), vec![0]).unwrap();
        let next = peer.try_submit(op::Recv::new(slot)).unwrap();
        peer.send_with_imm((), 2).await.0.unwrap();
        assert_eq!(stream.write(b"xyz").await.unwrap(), 3);
        assert_eq!(
            padding.await.0.unwrap(),
            RecvEvent::RemoteWrite {
                len: 0,
                imm: 6 << 16
            }
        );
        assert_eq!(
            next.await.0.unwrap(),
            RecvEvent::RemoteWrite { len: 3, imm: 3 }
        );
        grant.read_into(0, &mut dst[..3]).unwrap();
        assert_eq!(&dst[..3], b"xyz");
        // Advancing more credits than were posted is terminal.
        peer.send_with_imm((), 5).await.0.unwrap();
        assert!(protocol.await.unwrap().is_err());
        assert!(stream.read(&mut dst).await.is_err());
        assert!(stream.write(b"fail").await.is_err());
        peer.closed().await;
        grant.reclaim().await.unwrap();
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_ring_caller_timeout_and_invalid_token() {
    use rdma_io::Error;
    use rdma_io::v3::op;
    use rdma_io_tests::test_helpers::connect_addr_for;

    run_v3_modes(require_v3_device!(ib), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        for (token_size, reply) in [(20, false), (20, true), (32, false), (32, true)] {
            let peer = async {
                let prepared = listener
                    .prepare_accept(QueueDepths::default())
                    .await
                    .unwrap();
                let slot = RegisteredBuf::register(prepared.pd(), vec![0; token_size]).unwrap();
                let recv = prepared.try_submit(op::Recv::new(slot)).unwrap();
                let peer = prepared.establish().await.unwrap();
                let (event, mut token) = recv.await;
                event.unwrap();
                if reply {
                    token.as_mut_slice()[0] = 0;
                    peer.send(token).await.0.unwrap();
                }
                peer.closed().await;
            };
            let setup = async {
                if token_size == 20 {
                    CreditRingStream::connect(&handle, addr, CreditRingConfig::default())
                        .await
                        .map(drop)
                } else {
                    ReadRingStream::connect(&handle, addr, ReadRingConfig::default())
                        .await
                        .map(drop)
                }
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
    use rdma_io_tests::test_helpers::connect_addr_for;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let ctx = require_v3_device!();
    let immediate = ctx.transport_type() == Some(rdma_io_sys::IBV_TRANSPORT_IB);
    run_v3_modes(ctx, async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        let config = CreditRingConfig::default();
        let too_deep = CreditRingConfig {
            send_window: 8,
            recv_window: 8,
            ..config
        };
        assert!(matches!(
            retry_addr_in_use("v3 credit-ring connect", || CreditRingStream::connect(
                &handle, addr, too_deep
            ))
            .await,
            Err(rdma_io::Error::InvalidArg(_))
        ));
        let read = ReadRingConfig::default();
        for invalid in [
            ReadRingConfig {
                recv_pipeline: usize::MAX,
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
                retry_addr_in_use("v3 credit-ring connect", || CreditRingStream::connect(
                    &handle, addr, config
                ))
                .await,
                Err(rdma_io::Error::InvalidArg(_))
            ));
            assert!(matches!(
                retry_addr_in_use("v3 read-ring connect", || ReadRingStream::connect(
                    &handle, addr, read
                ))
                .await,
                Err(rdma_io::Error::InvalidArg(_))
            ));
        } else {
            let ((mut client, cp), (mut server, sp)) = tokio::try_join!(
                CreditRingStream::connect(&handle, addr, config),
                CreditRingStream::accept(&listener, config),
            )
            .unwrap();
            let mut byte = [0];
            assert!(client.read(&mut byte).now_or_never().is_none());
            drop(cp);
            assert!(client.read(&mut byte).await.is_err());
            assert!(client.write(b"x").await.is_err());
            sp.await.unwrap();
            assert_eq!(server.read(&mut byte).await.unwrap(), 0);
            let ((mut client, cp), (mut server, sp)) = tokio::try_join!(
                ReadRingStream::connect(&handle, addr, read),
                ReadRingStream::accept(&listener, read),
            )
            .unwrap();
            drop(cp);
            assert!(client.read(&mut byte).await.is_err());
            assert!(client.write(b"x").await.is_err());
            sp.await.unwrap();
            assert_eq!(server.read(&mut byte).await.unwrap(), 0);
        }
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_ring_wire_and_credit_return() {
    use rdma_io::v3::stream::ring::{
        CreditWindow, ReceiveRing, decode_credit_token, encode_credit_token,
    };
    use rdma_io::v3::{RecvEvent, SharedRegisteredMemory, op};

    run_v3_modes(require_v3_device!(ib), async |handle, progress| {
        let (writer, owner) = explicit_pair(&handle).await;
        let foreign = SharedRegisteredMemory::register(writer.pd(), 16).unwrap();
        assert!(owner.publish_shared(foreign).is_err());
        let memory = SharedRegisteredMemory::register(owner.pd(), 16).unwrap();
        let grant = owner.publish_shared(memory).unwrap();
        let remote = grant.descriptor();
        let token = encode_credit_token(remote).unwrap();
        let send = RegisteredBuf::register(owner.pd(), token.to_vec()).unwrap();
        let dst = RegisteredBuf::register(writer.pd(), vec![0; 20]).unwrap();
        let receive = writer.try_submit(op::Recv::new(dst)).unwrap();
        owner.send(send).await.0.unwrap();
        let (event, token) = receive.await;
        assert_eq!(event.unwrap(), RecvEvent::Message { len: 20, imm: None });
        let target = decode_credit_token(token.as_slice()).unwrap();
        let mut tx = CreditWindow::new(target.capacity(), 2).unwrap();
        let mut rx = ReceiveRing::credit(remote.capacity(), 2).unwrap();
        let mut posted = Vec::new();
        let mut receives = Vec::new();
        for data in [b"first".as_slice(), b"second"] {
            let slot = RegisteredBuf::register(owner.pd(), vec![0]).unwrap();
            receives.push(owner.try_submit(op::Recv::new(slot)).unwrap());
            tx.try_write(data.len(), |wr| {
                let buf = RegisteredBuf::register(writer.pd(), data.to_vec())?;
                let write = op::Write::with_imm(buf, target, wr.offset(), wr.immediate());
                posted.push(writer.try_submit(write).unwrap());
                Ok(())
            })
            .unwrap();
        }
        for ticket in posted {
            ticket.await.0.unwrap();
        }
        let mut replacements = Vec::new();
        for ticket in receives {
            let (event, slot) = ticket.await;
            let id = rx.on_write(event.unwrap()).unwrap();
            replacements.push(owner.try_submit(op::Recv::new(slot)).unwrap());
            rx.reposted(id).unwrap();
        }
        assert_eq!(rx.credits(), 0);
        let mut output = [0; 11];
        let mut filled = 0;
        while filled < output.len() {
            filled += rx
                .read_into(&mut output[filled..], |offset, dst| {
                    grant.read_into(offset, dst)
                })
                .unwrap();
        }
        assert_eq!(&output, b"firstsecond");
        let ack = writer.try_submit(op::Recv::new(token)).unwrap();
        owner.send_with_imm((), rx.credits()).await.0.unwrap();
        let event = ack.await.0.unwrap();
        assert_eq!(
            event,
            RecvEvent::Message {
                len: 0,
                imm: Some(2)
            }
        );
        tx.on_credit(event).unwrap();
        assert!(grant.reclaim().await.is_err());
        drop(replacements);
        owner.close().await.unwrap();
        writer.closed().await;
        owner.reclaim_shared(grant.id()).await.unwrap();
        assert!(grant.read_into(0, &mut output).is_err());
        assert!(grant.reclaim().await.is_err());
        assert_eq!(&output, b"firstsecond");
        assert_eq!(owner.outstanding_exports(), 0);
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_immediate_messages_and_doorbells() {
    use rdma_io::Error;
    use rdma_io::v3::{PostError, RecvEvent, RemoteAccess, op};
    use rdma_io_tests::test_helpers::connect_addr_for;

    run_v3_modes(require_v3_device!(), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        let pool = PoolConfig {
            buffer_size: 8,
            buffer_count: 1,
        };
        let options = ConnectionOptions::default().depths(QueueDepths { send: 8, recv: 24 });
        let (client, server) = tokio::try_join!(
            retry_addr_in_use("v3 connect", || handle.connect_with(addr, options)),
            listener.accept_with(options.receive_pool(pool))
        )
        .unwrap();
        for qp in [&client, &server] {
            let caps = qp.capabilities().unwrap();
            assert_eq!((caps.send_capacity, caps.recv_capacity), (8, 24));
        }
        drop(listener);
        let export = client
            .export(b"data....".to_vec(), RemoteAccess::ReadWrite)
            .unwrap()
            .publish()
            .unwrap();
        let remote = export.descriptor();
        let data = RegisteredBuf::register(server.pd(), vec![0; 4]).unwrap();
        let (read, data) = server.read(data, remote, 0).await;
        read.unwrap();
        let dst = RegisteredBuf::register(client.pd(), vec![0; 8]).unwrap();
        let receive = client.try_submit(op::Recv::new(dst)).unwrap();
        let message = op::Send::with_imm(data, 0x80ab_1200);
        let expected = if !server.capabilities().unwrap().immediate_data {
            let Err(PostError::Rejected(Error::InvalidArg(_), message)) =
                server.try_submit(message)
            else {
                panic!("unsupported SEND_WITH_IMM must be rejected before posting");
            };
            let (result, ()) = server.write_with_imm((), remote, 0, 0).await;
            assert!(matches!(result, Err(Error::InvalidArg(_))));
            // Rejections must leave the QP and the posted receive usable.
            server.send(message.into_inner()).await.0.unwrap();
            let (event, dst) = receive.await;
            assert_eq!(event.unwrap(), RecvEvent::Message { len: 4, imm: None });
            assert_eq!(dst.as_slice(), b"data");
            b"data...."
        } else {
            let (sent, data) = server.try_submit(message).unwrap().await;
            sent.unwrap();
            let (event, dst) = receive.await;
            assert_eq!(
                event.unwrap(),
                RecvEvent::Message {
                    len: 4,
                    imm: Some(0x80ab_1200)
                }
            );
            assert_eq!(dst.as_slice(), b"data");

            let (sent, ()) = client.send_with_imm((), 0).await;
            sent.unwrap();
            let control = server.recv().await.unwrap();
            assert!(control.is_empty());
            assert_eq!(control.imm(), Some(0));
            drop(control);

            let (result, ()) = server.write_with_imm((), remote, 9, 1).await;
            assert!(matches!(result, Err(Error::InvalidArg(_))));
            // The doorbell receive is smaller than the write and must stay untouched.
            let receive = client.try_submit(op::Recv::new(dst.slice(4..5))).unwrap();
            // Post overlapping writes in order, without waiting between them.
            let prefix = RegisteredBuf::register(server.pd(), b"abXX".to_vec()).unwrap();
            let first = server
                .try_submit(op::Write::new(prefix, remote, 0))
                .unwrap();
            let write = op::Write::with_imm(data, remote, 2, 0x0002_0004);
            let (written, data) = server.try_submit(write).unwrap().await;
            written.unwrap();
            first.await.0.unwrap();
            assert_eq!(data.as_slice(), b"data");
            let (event, dst) = receive.await;
            assert_eq!(
                event.unwrap(),
                RecvEvent::RemoteWrite {
                    len: 4,
                    imm: 0x0002_0004
                }
            );
            assert_eq!(dst.as_slice(), &[0]);

            let receive = client.try_submit(op::Recv::new(dst)).unwrap();
            let (written, ()) = server.write_with_imm((), remote, 6, 0).await;
            written.unwrap();
            let (event, dst) = receive.await;
            assert_eq!(event.unwrap(), RecvEvent::RemoteWrite { len: 0, imm: 0 });
            assert_eq!(dst.into_inner().as_slice(), b"data");
            b"abdata.."
        };
        server.close().await.unwrap();
        client.closed().await;
        assert_eq!(export.reclaim().await.unwrap(), expected);
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_atomic_operations() {
    use rdma_io::Error;
    use rdma_io::v3::{PostError, RemoteAccess, op};

    run_v3_modes(require_v3_device!(atomic), async |handle, progress| {
        let (client, server) = explicit_pair(&handle).await;
        assert!(client.capabilities().unwrap().atomic_initiator);
        assert!(server.capabilities().unwrap().atomic_responder);
        let grant = server
            .export(vec![0; 16], RemoteAccess::Atomic)
            .unwrap()
            .publish()
            .unwrap();
        let remote = grant.descriptor();
        let buf = RegisteredBuf::register(client.pd(), vec![0xff; 16]).unwrap();
        let (old, buf) = client.compare_and_swap(buf, remote, 8, 0, 42).await;
        assert_eq!(old.unwrap(), 0);
        assert_eq!(buf.as_slice(), 0u64.to_ne_bytes());
        let ticket = client
            .try_submit(op::CompareAndSwap::new(buf, remote, 8, 0, 99))
            .unwrap();
        let (old, mut buf) = ticket.await;
        assert_eq!(old.unwrap(), 42);
        assert_eq!(buf.as_slice(), 42u64.to_ne_bytes());
        assert_eq!(&buf.as_mut_slice()[8..], &[0xff; 8]);

        let read_grant = server
            .export(vec![1; 8], RemoteAccess::Read)
            .unwrap()
            .publish()
            .unwrap();
        let other = RegisteredBuf::register(client.pd(), vec![0; 8]).unwrap();
        let first = client
            .try_submit(op::FetchAndAdd::new(buf, remote, 8, 5))
            .unwrap();
        // Without a driver turn the FAA holds the only negotiated READ/atomic credit.
        let Err(PostError::Rejected(Error::WouldBlock, read)) =
            client.try_submit(op::Read::new(other, read_grant.descriptor(), 0))
        else {
            panic!("READ bypassed the atomic credit");
        };
        let (result, other) = client.submit(read).await;
        result.unwrap();
        assert_eq!(other.as_slice(), &[1; 8]);
        let (old, buf) = first.await;
        assert_eq!(old.unwrap(), 42);
        let ((a, _), (b, _)) = tokio::join!(
            client.fetch_and_add(buf, remote, 8, 1),
            client.fetch_and_add(other, remote, 8, 1),
        );
        let mut old = [a.unwrap(), b.unwrap()];
        old.sort_unstable();
        assert_eq!(old, [47, 48]);

        let pool = RegisteredBufPool::new(
            client.pd(),
            PoolConfig {
                buffer_size: 8,
                buffer_count: 1,
            },
        )
        .unwrap();
        let buf = pool.try_acquire().unwrap();
        drop(
            client
                .try_submit(op::FetchAndAdd::new(buf, remote, 8, 1))
                .unwrap(),
        );
        assert_eq!(pool.available(), 0);
        client.close().await.unwrap();
        server.closed().await;
        assert_eq!(pool.available(), 1);
        let bytes = grant.reclaim().await.unwrap();
        assert_eq!(&bytes[..8], &[0; 8]);
        assert_eq!(&bytes[8..], &50u64.to_ne_bytes());
        read_grant.reclaim().await.unwrap();
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_atomic_rejections_return_the_buffer() {
    use rdma_io::Error;
    use rdma_io::v3::{PostError, RemoteAccess, RemoteRegion, op};

    let ctx = require_v3_device!();
    let supported = ctx.transport_type() == Some(rdma_io_sys::IBV_TRANSPORT_IB)
        && ctx.query_device().unwrap().atomic_cap != rdma_io_sys::IBV_ATOMIC_NONE;
    run_v3_modes(ctx, async |handle, progress| {
        let (client, server) = explicit_pair(&handle).await;
        let export = server.export(vec![0; 16], RemoteAccess::Atomic);
        let grant = if supported {
            assert!(server.export(vec![0; 7], RemoteAccess::Atomic).is_err());
            Some(export.unwrap().publish().unwrap())
        } else {
            assert!(matches!(export, Err(Error::InvalidArg(_))));
            assert!(!client.capabilities().unwrap().atomic_initiator);
            assert!(!server.capabilities().unwrap().atomic_responder);
            None
        };
        let remote = match &grant {
            Some(grant) => grant.descriptor(),
            None => RemoteRegion::new(0, 0, 16, RemoteAccess::Atomic).unwrap(),
        };
        let rw =
            RemoteRegion::new(remote.addr(), remote.rkey(), 16, RemoteAccess::ReadWrite).unwrap();
        let buf = || RegisteredBuf::register(client.pd(), vec![7; 16]).unwrap();
        for (view, region, offset) in [
            (buf().slice(..7), remote, 0),
            (buf().slice(1..), remote, 0),
            (buf().slice(..), remote, 1),
            (buf().slice(..), remote, 16),
            (buf().slice(..), rw, 0),
        ] {
            let Err(PostError::Rejected(Error::InvalidArg(_), op)) =
                client.try_submit(op::FetchAndAdd::new(view, region, offset, 1))
            else {
                panic!("invalid atomic operation accepted");
            };
            assert_eq!(op.into_inner().into_inner().as_slice(), &[7; 16]);
        }
        if !supported {
            assert!(matches!(
                client.try_submit(op::CompareAndSwap::new(buf(), remote, 0, 0, 1)),
                Err(PostError::Rejected(Error::InvalidArg(_), _))
            ));
        }
        client.abort();
        if let Some(grant) = grant {
            server.closed().await;
            assert_eq!(grant.reclaim().await.unwrap(), vec![0; 16]);
        }
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_one_sided_views_and_read_credit() {
    use rdma_io::Error;
    use rdma_io::v3::{PostError, RemoteAccess, RemoteRegion, op};

    run_v3_modes(require_v3_device!(), async |handle, progress| {
        let (client, server) = explicit_pair(&handle).await;
        let export = server
            .export(b"abcdefgh".to_vec(), RemoteAccess::ReadWrite)
            .unwrap()
            .publish()
            .unwrap();
        let remote = export.descriptor();
        let read_only =
            RemoteRegion::new(remote.addr(), remote.rkey(), 8, RemoteAccess::Read).unwrap();
        let mut src = RegisteredBuf::register(client.pd(), b"-1234-".to_vec())
            .unwrap()
            .slice(1..);
        src.set_len(4).unwrap();
        let Err(PostError::Rejected(Error::InvalidArg(_), op)) =
            client.try_submit(op::Write::new(src, read_only, 2))
        else {
            panic!("write to read-only descriptor was not rejected");
        };
        let (result, src) = client.write(op.into_inner(), remote, 5).await;
        assert!(matches!(result, Err(Error::InvalidArg(_))));
        assert_eq!(src.as_slice(), b"1234");
        let (result, src) = client.write(src, remote, 2).await;
        result.unwrap();
        assert_eq!(src.into_inner().as_slice(), b"-1234-");

        let wrong = RegisteredBuf::register(server.pd(), vec![7; 4]).unwrap();
        let (result, wrong) = client.read(wrong, remote, 2).await;
        assert!(matches!(result, Err(Error::InvalidArg(_))));
        assert_eq!(wrong.as_slice(), &[7; 4]);
        let empty = RegisteredBuf::register(client.pd(), vec![0])
            .unwrap()
            .slice(..0);
        assert!(matches!(
            client.try_submit(op::Read::new(empty, remote, 0)),
            Err(PostError::Rejected(Error::InvalidArg(_), _))
        ));
        let mut dst = RegisteredBuf::register(client.pd(), vec![0; 6])
            .unwrap()
            .slice(1..5);
        dst.set_len(0).unwrap();
        let (result, dst) = client.read(dst, remote, 5).await;
        assert!(matches!(result, Err(Error::InvalidArg(_))));
        assert!(dst.is_empty());
        let next = RegisteredBuf::register(client.pd(), vec![0; 8]).unwrap();
        // No driver turn between these calls: the first READ still owns the credit.
        let first = client.try_submit(op::Read::new(dst, read_only, 2)).unwrap();
        let Err(PostError::Rejected(Error::WouldBlock, second)) =
            client.try_submit(op::Read::new(next, remote, 0))
        else {
            panic!("second READ must wait for the single negotiated credit");
        };
        // Completion, not collection of the first ticket, returns the credit.
        let (result, all) = client.read(second.into_inner(), remote, 0).await;
        result.unwrap();
        assert_eq!(all.as_slice(), b"ab1234gh");
        let (result, dst) = first.await;
        result.unwrap();
        assert_eq!(dst.as_slice(), b"1234");
        assert_eq!(dst.into_inner().as_slice(), b"\x001234\x00");

        client.close().await.unwrap();
        server.closed().await;
        let bytes = export.reclaim().await.unwrap();
        assert_eq!(bytes, b"ab1234gh");
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_revoked_registration_fails_only_its_connection() {
    use rdma_io::v3::{RemoteAccess, RemoteRegion, op};

    run_v3_modes(require_v3_device!(), async |handle, progress| {
        let (reader, owner) = explicit_pair(&handle).await;
        let (other, peer) = explicit_pair(&handle).await;

        // Keep the test bytes allocated and never re-register in this PD.
        // A managed v3 grant cannot be reclaimed while the QP is live.
        let mut bytes = b"data".to_vec();
        let registration = owner
            .pd()
            .reg_mr(&mut bytes, AccessFlags::REMOTE_READ)
            .unwrap();
        let remote = RemoteRegion::new(
            registration.addr() as u64,
            registration.rkey(),
            registration.length(),
            RemoteAccess::Read,
        )
        .unwrap();
        let dst = RegisteredBuf::register(reader.pd(), vec![0; 4]).unwrap();
        let (result, mut dst) = reader.read(dst, remote, 0).await;
        result.unwrap();
        assert_eq!(dst.as_slice(), b"data");
        drop(registration);
        dst.set_len(0).unwrap();
        let (result, dst) = reader
            .try_submit(op::Read::new(dst, remote, 0))
            .unwrap()
            .await;
        let Err(rdma_io::Error::WorkCompletion { status, .. }) = result else {
            panic!("expected a failed READ completion after revocation: {result:?}");
        };
        // iWARP can terminate the connection and flush the READ instead
        // of delivering a remote-access error to the requester.
        assert!(
            status == rdma_io_sys::IBV_WC_REM_ACCESS_ERR
                || (reader.pd().context().transport_type()
                    == Some(rdma_io_sys::IBV_TRANSPORT_IWARP)
                    && status == rdma_io_sys::IBV_WC_WR_FLUSH_ERR),
            "unexpected revoked READ status: {status}"
        );
        assert!(dst.is_empty());
        assert_eq!(bytes, b"data");
        reader.abort();
        owner.abort();

        let msg = RegisteredBuf::register(other.pd(), b"ok".to_vec()).unwrap();
        let dst = RegisteredBuf::register(peer.pd(), vec![0; 2]).unwrap();
        let receive = peer.try_submit(op::Recv::new(dst)).unwrap();
        other.send(msg).await.0.unwrap();
        let (result, dst) = receive.await;
        result.unwrap();
        assert_eq!(dst.as_slice(), b"ok");
        other.close().await.unwrap();
        peer.closed().await;
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_detached_export_requires_drain_not_peer_ack() {
    use rdma_io::Error;
    use rdma_io::v3::{RemoteAccess, op};

    run_v3_modes(require_v3_device!(), async |handle, progress| {
        let (reader, owner) = explicit_pair(&handle).await;
        let bytes = b"data".to_vec();
        let ptr = bytes.as_ptr();
        let staged = owner.export(bytes, RemoteAccess::Read).unwrap();
        assert_eq!(owner.outstanding_exports(), 0);
        let grant = staged.publish().unwrap();
        let id = grant.id();
        let remote = grant.descriptor();
        drop(grant);
        assert_eq!(owner.outstanding_exports(), 1);
        let unrelated = reader
            .export(vec![9], RemoteAccess::Read)
            .unwrap()
            .publish()
            .unwrap();
        assert_ne!(id, unrelated.id());

        // This protocol has a single grant and one release message.
        let ack = RegisteredBuf::register(owner.pd(), vec![0; 4]).unwrap();
        let ack = owner.try_submit(op::Recv::new(ack)).unwrap();
        let dst = RegisteredBuf::register(reader.pd(), vec![0; 4]).unwrap();
        let (read, dst) = reader.read(dst, remote, 0).await;
        read.unwrap();
        assert_eq!(dst.as_slice(), b"data");
        let done = RegisteredBuf::register(reader.pd(), b"done".to_vec()).unwrap();
        reader.send(done).await.0.unwrap();
        let (received, ack) = ack.await;
        received.unwrap();
        assert_eq!(ack.as_slice(), b"done");

        assert!(matches!(
            reader.reclaim_export(id).await,
            Err(Error::InvalidArg(_))
        ));
        assert!(matches!(
            owner.reclaim_export(id).await,
            Err(Error::ConnectionFault(_))
        ));
        assert_eq!(owner.outstanding_exports(), 1);
        // A premature acknowledgement must not invalidate a still-live key.
        reader.read(dst, remote, 0).await.0.unwrap();
        reader.close().await.unwrap();
        owner.closed().await;
        let bytes = owner.reclaim_export(id).await.unwrap();
        assert_eq!(bytes.as_ptr(), ptr);
        assert_eq!(bytes, b"data");
        assert!(matches!(
            owner.reclaim_export(id).await,
            Err(Error::InvalidArg(_))
        ));
        assert_eq!(unrelated.reclaim().await.unwrap(), [9]);
        assert_eq!(owner.outstanding_exports(), 0);
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_abort_during_export_drain() {
    use futures_util::FutureExt;
    use rdma_io::v3::{CloseReason, ExportId, RemoteAccess, op};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::{Context, Wake, Waker};

    struct OnAbort {
        qp: QueuePair,
        id: ExportId,
        waiting: AtomicBool,
    }

    impl Wake for OnAbort {
        fn wake(self: Arc<Self>) {
            // Poll immediately inside the closure notification, before abort returns.
            assert_eq!(self.qp.close_reason(), Some(CloseReason::LocalAbort));
            self.waiting.store(
                self.qp.reclaim_export(self.id).now_or_never().is_none(),
                Ordering::Release,
            );
        }
    }

    run_v3_modes(require_v3_device!(), async |handle, progress| {
        let (reader, owner) = explicit_pair(&handle).await;
        let pd = Arc::downgrade(owner.pd());
        let export = owner
            .export(b"data".to_vec(), RemoteAccess::Read)
            .unwrap()
            .publish()
            .unwrap();
        let remote = export.descriptor();
        let acks = RegisteredBufPool::new(
            owner.pd(),
            PoolConfig {
                buffer_count: 1,
                buffer_size: 1,
            },
        )
        .unwrap();
        // Detach the wait for a peer acknowledgement that never comes.
        drop(
            owner
                .try_submit(op::Recv::new(acks.try_acquire().unwrap()))
                .unwrap(),
        );

        let buf = RegisteredBuf::register(reader.pd(), vec![0; 4]).unwrap();
        let first = reader.try_submit(op::Read::new(buf, remote, 0)).unwrap();
        let next = RegisteredBuf::register(reader.pd(), vec![7; 4]).unwrap();
        let mut waiting = Box::pin(reader.read(next, remote, 0));
        assert!(waiting.as_mut().now_or_never().is_none());
        let (result, first) = first.await;
        result.unwrap();
        assert_eq!(first.as_slice(), b"data");

        // The credit is now available, but the waiter has not polled again.
        let observer = Arc::new(OnAbort {
            qp: owner.clone(),
            id: export.id(),
            waiting: AtomicBool::new(false),
        });
        let waker = Waker::from(observer.clone());
        let mut closed = Box::pin(owner.closed());
        assert!(
            closed
                .as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        reader.abort();
        owner.abort();
        assert!(
            observer.waiting.load(Ordering::Acquire),
            "reclaim did not wait for retirement"
        );
        drop((closed, waker, observer));
        // Cancelling the waiter cannot cancel the driver's responder drain.
        assert!(export.reclaim().now_or_never().is_none());
        assert_eq!(acks.available(), 0);
        let (result, next) = waiting.await;
        assert!(matches!(result, Err(rdma_io::Error::ConnectionFault(_))));
        assert_eq!(next.as_slice(), &[7; 4]);
        handle.abort();
        progress.await.unwrap().unwrap();
        assert_eq!(acks.available(), 1);
        drop((acks, owner, reader));
        assert!(pd.upgrade().is_some());
        let bytes = export.reclaim().await.unwrap();
        assert_eq!(bytes, b"data");
        assert!(pd.upgrade().is_none());
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_shared_heap_write_and_retirement() {
    use rdma_io::v3::{RemoteAccess, SharedRegisteredMemory};

    run_v3_modes(require_v3_device!(), async |handle, progress| {
        let (writer, owner) = explicit_pair(&handle).await;
        let memory = SharedRegisteredMemory::register(owner.pd(), 65536).unwrap();
        let mut dst = [1; 33];
        memory.read_into(65503, &mut dst).unwrap();
        assert_eq!(dst, [0; 33]);
        let grant = owner.publish_shared(memory).unwrap();
        let remote = grant.descriptor();
        assert_eq!(remote.access(), RemoteAccess::Write);
        assert_eq!(remote.capacity(), 65536);
        let src = RegisteredBuf::register(writer.pd(), (0..33).collect()).unwrap();
        let (result, src) = writer.write(src, remote, 65503).await;
        result.unwrap();
        // Order the CPU copy after the peer's write using an ordinary SEND,
        // including on transports without WRITE_WITH_IMM.
        let slot = RegisteredBuf::register(owner.pd(), vec![0; 33]).unwrap();
        let recv = owner.try_submit(rdma_io::v3::op::Recv::new(slot)).unwrap();
        let (sent, src) = writer.send(src).await;
        sent.unwrap();
        recv.await.0.unwrap();
        grant.read_into(65503, &mut dst).unwrap();
        assert_eq!(dst.as_slice(), src.as_slice());
        owner.close().await.unwrap();
        writer.closed().await;
        grant.reclaim().await.unwrap();
        assert!(grant.read_into(0, &mut dst).is_err());
        assert_eq!(dst.as_slice(), src.as_slice());
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_export_outlives_connection_and_driver() {
    use rdma_io::v3::{RemoteAccess, RemoteRegion};

    run_v3_modes(require_v3_device!(), async |handle, progress| {
        let (client, server) = explicit_pair(&handle).await;
        let pd = Arc::downgrade(server.pd());
        assert!(matches!(
            server.export(Vec::new(), RemoteAccess::Read),
            Err(rdma_io::Error::InvalidArg(_))
        ));

        let pending = server.export(vec![1], RemoteAccess::Read).unwrap();
        if server.pd().context().transport_type() == Some(rdma_io_sys::IBV_TRANSPORT_IWARP) {
            let large = server.export(vec![0; 65536], RemoteAccess::Read).unwrap();
            assert!(matches!(
                large.publish(),
                Err(rdma_io::Error::InvalidArg(_))
            ));
        }
        let cq = server.pd().context().create_cq(16).unwrap();
        assert!(matches!(
            server.pd().create_qp(&cq, &cq, &QpInitAttr::default()),
            Err(rdma_io::Error::InvalidArg(_))
        ));
        let cancelled = server.export(vec![2], RemoteAccess::Write).unwrap();
        assert_eq!(cancelled.into_inner(), [2]);
        assert_eq!(server.outstanding_exports(), 0);
        let mut exports = Vec::new();
        for access in [
            RemoteAccess::Read,
            RemoteAccess::Write,
            RemoteAccess::ReadWrite,
        ] {
            let mut bytes = Vec::with_capacity(64);
            bytes.extend_from_slice(b"data");
            let addr = bytes.as_ptr() as u64;
            let export = server.export(bytes, access).unwrap().publish().unwrap();
            let descriptor = export.descriptor();
            assert_eq!(
                descriptor,
                RemoteRegion::new(addr, descriptor.rkey(), 4, access).unwrap()
            );
            exports.push((export, addr));
        }

        server.close().await.unwrap();
        client.closed().await;
        assert!(matches!(
            pending.publish(),
            Err(rdma_io::Error::ConnectionFault(_))
        ));
        assert_eq!(server.outstanding_exports(), 3);
        assert!(matches!(
            server.export(vec![0], RemoteAccess::Write),
            Err(rdma_io::Error::ConnectionFault(_))
        ));
        drop((client, server));
        handle.shutdown();
        progress.await.unwrap().unwrap();
        assert!(pd.upgrade().is_some());
        for (export, addr) in exports {
            let bytes = export.reclaim().await.unwrap();
            assert_eq!(bytes.as_ptr() as u64, addr);
            assert_eq!(bytes, b"data");
        }
        assert!(pd.upgrade().is_none());
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_managed_receives_repost_after_echo() {
    use futures_util::{FutureExt, StreamExt};
    use rdma_io::v3::{PostError, op};

    let ctx = require_v3_device!();
    for mode in V3_MODES {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (handle, driver) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .completion_mode(mode)
                .build(ctx.clone())
                .unwrap();
            let progress = tokio::spawn(driver.run());
            let (client, server) = managed_pair(&handle, 2, 1).await;

            let buf = RegisteredBuf::register(client.pd(), b"first".to_vec()).unwrap();
            let Err(PostError::Rejected(rdma_io::Error::InvalidArg(_), recv)) =
                client.try_submit(op::Recv::new(buf))
            else {
                panic!("explicit RECV must not compete with the pool");
            };
            let (result, mut buf) = client.recv_into(recv.into_inner()).await;
            assert!(matches!(result, Err(rdma_io::Error::InvalidArg(_))));
            assert_eq!(buf.as_slice(), b"first");
            assert!(server.recv().now_or_never().is_none());
            let mut cancelled = server.receives();
            assert!(cancelled.next().now_or_never().is_none());

            // A cancelled next() must not reserve a message for the idle stream.
            let mut slot = None;
            for payload in [b"first".as_slice(), b"2"] {
                buf.as_mut_slice()[..payload.len()].copy_from_slice(payload);
                buf.set_len(payload.len()).unwrap();
                let (sent, returned) = client.send(buf).await;
                sent.unwrap();
                buf = returned;
                let msg = server.recv().await.unwrap();
                assert_eq!(msg.as_slice(), payload);
                assert_eq!(msg.imm(), None);
                let ptr = msg.as_slice().as_ptr() as usize;
                assert_eq!(*slot.get_or_insert(ptr), ptr);
                let (sent, msg) = server.send(msg).await;
                sent.unwrap();
                assert_eq!(msg.as_slice().as_ptr() as usize, ptr);
                // Return the only receive slot while the FD driver is idle.
                std::thread::spawn(move || drop(msg)).join().unwrap();
                tokio::task::yield_now().await;
            }

            drop(cancelled);
            let mut stream = client.receives();
            let first = stream.next().await.unwrap().unwrap();
            assert_eq!(first.as_slice(), b"first");
            drop(stream);
            let second = client.recv().await.unwrap();
            assert_eq!(second.as_slice(), b"2");
            server.close().await.unwrap();
            assert!(server.receives().next().await.is_none());
            let mut ended = client.receives();
            assert!(ended.next().await.unwrap().is_err());
            assert!(ended.next().await.is_none());
            handle.shutdown();
            progress.await.unwrap().unwrap();
            assert_eq!(first.as_slice(), b"first");
        })
        .await
        .unwrap_or_else(|_| panic!("{mode:?} managed receive timed out"));
    }
}

async fn exchange_messages(
    client: &QueuePair,
    server: &QueuePair,
) -> (RegisteredBuf, RegisteredBuf, ReceivedBuf, ReceivedBuf) {
    let a = RegisteredBuf::register(client.pd(), vec![1]).unwrap();
    let b = RegisteredBuf::register(server.pd(), vec![2]).unwrap();
    let ((sent_a, a), (sent_b, b)) = tokio::join!(client.send(a), server.send(b));
    sent_a.unwrap();
    sent_b.unwrap();
    let (at_client, at_server) = tokio::try_join!(client.recv(), server.recv()).unwrap();
    assert_eq!(at_client.as_slice(), &[2]);
    assert_eq!(at_server.as_slice(), &[1]);
    (a, b, at_client, at_server)
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_symmetric_forwarding_with_tiny_pools() {
    let ctx = require_v3_device!();
    for mode in V3_MODES {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (handle, driver) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .completion_mode(mode)
                .build(ctx.clone())
                .unwrap();
            let mut progress = std::pin::pin!(driver.run());
            let exchange = async {
                for depth in [1, 2] {
                    let (client, server) = managed_pair(&handle, depth, depth).await;
                    let (mut a, mut b, at_client, at_server) =
                        exchange_messages(&client, &server).await;
                    if depth == 1 {
                        // Neither peer can forward its only receive in place.
                        a.as_mut_slice().copy_from_slice(at_client.as_slice());
                        b.as_mut_slice().copy_from_slice(at_server.as_slice());
                        drop((at_client, at_server));
                        // The biased select polls the common driver first on
                        // resumption, so both reposts precede either iWARP SEND.
                        tokio::task::yield_now().await;
                        let (left, right) = tokio::join!(client.send(a), server.send(b));
                        left.0.unwrap();
                        right.0.unwrap();
                    } else {
                        // Each side still has a posted slot for the other's echo.
                        let (left, right) =
                            tokio::join!(client.send(at_client), server.send(at_server));
                        left.0.unwrap();
                        right.0.unwrap();
                    }
                    let (left, right) = tokio::try_join!(client.recv(), server.recv()).unwrap();
                    assert_eq!(left.as_slice(), &[1]);
                    assert_eq!(right.as_slice(), &[2]);
                    client.close().await.unwrap();
                    server.closed().await;
                }
            };
            tokio::select! {
                biased;
                exit = &mut progress => panic!("premature driver exit: {exit:?}"),
                () = exchange => {}
            }
            handle.shutdown();
            progress.await.unwrap();
        })
        .await
        .unwrap_or_else(|_| panic!("{mode:?} symmetric forwarding timed out"));
    }
}

#[test_log::test(tokio::test(flavor = "multi_thread", worker_threads = 2))]
async fn safe_v3_concurrent_senders_and_detached_tickets() {
    use futures_util::FutureExt;
    use rdma_io::v3::{PostError, op};

    let ctx = require_v3_device!();
    const COUNT: usize = 16;
    for mode in V3_MODES {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (handle, driver) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .completion_mode(mode)
                .build(ctx.clone())
                .unwrap();
            let progress = tokio::spawn(driver.run());
            let (client, server) = managed_pair(&handle, 1, COUNT).await;
            let pool = RegisteredBufPool::new(
                client.pd(),
                PoolConfig {
                    buffer_count: COUNT,
                    buffer_size: 1,
                },
            )
            .unwrap();
            let start = Arc::new(tokio::sync::Barrier::new(COUNT));
            let mut tasks = tokio::task::JoinSet::new();
            for i in 0..COUNT {
                let mut buf = pool.try_acquire().unwrap();
                buf.as_mut_slice()[0] = i as u8;
                buf.set_len(1).unwrap();
                let (client, server, start) = (client.clone(), server.clone(), start.clone());
                tasks.spawn(async move {
                    assert!(server.recv().now_or_never().is_none());
                    start.wait().await;
                    let mut op = op::Send::new(buf);
                    let ticket = loop {
                        match client.try_submit(op) {
                            Ok(ticket) => break ticket,
                            Err(PostError::Rejected(rdma_io::Error::WouldBlock, input)) => {
                                op = input;
                                tokio::task::yield_now().await;
                            }
                            Err(error) => panic!("unexpected submit failure: {error}"),
                        }
                    };
                    if i % 2 == 0 {
                        drop(ticket);
                    } else {
                        let (result, buf) = ticket.await;
                        result.unwrap();
                        assert_eq!(buf.as_slice(), &[i as u8]);
                    }
                    server.recv().await.unwrap().as_slice()[0]
                });
            }
            let mut received = Vec::new();
            while let Some(result) = tasks.join_next().await {
                received.push(result.unwrap());
            }
            received.sort_unstable();
            assert_eq!(received, (0..COUNT as u8).collect::<Vec<_>>());
            let mut pending = Box::pin(server.recv());
            assert!(pending.as_mut().now_or_never().is_none());
            handle.shutdown();
            assert!(pending.await.is_err());
            progress.await.unwrap().unwrap();
            assert_eq!(pool.available(), COUNT);
        })
        .await
        .unwrap_or_else(|_| panic!("{mode:?} concurrent submissions timed out"));
    }
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_graceful_drain_reposts_returned_receives() {
    use futures_util::FutureExt;
    use rdma_io::v3::{CloseReason, op};

    // RXE retries a SEND without a matching receive. iWARP need not do so.
    let ctx = require_v3_device!(ib);
    for mode in V3_MODES {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (handle, driver) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .completion_mode(mode)
                .build(ctx.clone())
                .unwrap();
            let progress = tokio::spawn(driver.run());
            let (client, server) = managed_pair(&handle, 1, 1).await;
            let (a, b, at_client, at_server) = exchange_messages(&client, &server).await;

            // Hold the server's only receive so the accepted client SEND cannot
            // drain. The client must still replenish its own queue while closing.
            let pending = client.try_submit(op::Send::new(a)).unwrap();
            assert!(client.close().now_or_never().is_none());
            drop(at_client);
            let ((sent, _), reply) = tokio::join!(server.send(b), client.recv());
            sent.unwrap();
            assert_eq!(reply.unwrap().as_slice(), &[2]);
            assert_eq!(client.close_reason(), None);
            drop(at_server);
            pending.await.0.unwrap();
            client.close().await.unwrap();
            assert_eq!(server.closed().await, CloseReason::PeerDisconnected);
            handle.shutdown();
            progress.await.unwrap().unwrap();
        })
        .await
        .unwrap_or_else(|_| panic!("{mode:?} stopped replenishing during graceful drain"));
    }
}

#[test_log::test]
fn safe_qp_create_destroy() {
    require_software_rdma!();
    let ctx = require_rdma_device();
    let pd = ctx.alloc_pd().unwrap();
    let send_cq = ctx.create_cq(16).unwrap();
    let recv_cq = ctx.create_cq(16).unwrap();

    let qp = pd
        .create_qp(
            &send_cq,
            &recv_cq,
            &QpInitAttr {
                qp_type: QpType::Rc,
                max_send_wr: 16,
                max_recv_wr: 16,
                ..Default::default()
            },
        )
        .expect("create_qp failed");
    assert!(qp.qp_num() > 0);
    println!("QP created: qp_num={}", qp.qp_num());
    // QP is dropped — RAII destroy
}

#[test_log::test]
fn safe_multiple_resources() {
    require_software_rdma!();
    let ctx = require_rdma_device();
    let pd1 = ctx.alloc_pd().unwrap();
    let pd2 = ctx.alloc_pd().unwrap();
    let cq1 = ctx.create_cq(32).unwrap();
    let cq2 = ctx.create_cq(64).unwrap();

    let mut buf1 = vec![0u8; 1024];
    let _mr1 = pd1.reg_mr(&mut buf1, AccessFlags::LOCAL_WRITE).unwrap();

    let _mr2 = pd2
        .reg_mr_owned(vec![0u8; 2048], AccessFlags::LOCAL_WRITE)
        .unwrap();

    let _qp1 = pd1.create_qp(&cq1, &cq2, &QpInitAttr::default()).unwrap();

    let _qp2 = pd2.create_qp(&cq2, &cq1, &QpInitAttr::default()).unwrap();

    // Everything dropped in reverse order — RAII handles it.
}

/// Verify iWARP device detection.
/// If any iWARP device is present (siw), `any_device_is_iwarp()` returns true.
/// Ring transports (CreditRing, ReadRing) require non-iWARP devices (InfiniBand/RoCE).
#[test_log::test]
fn iwarp_detection() {
    let is_iwarp = device::any_device_is_iwarp();
    println!("any_device_is_iwarp() = {is_iwarp}");

    // Cross-check: enumerate devices and look for transport type
    let devs = device::devices().expect("devices() failed");
    let mut found_iwarp = false;
    for d in &devs {
        let ctx = device::open_device_by_name(d.name()).unwrap();
        let port = ctx.query_port(1).unwrap();
        let transport = port.link_layer;
        println!("  {} link_layer={}", d.name(), transport);
        // link_layer 1 = InfiniBand, 2 = Ethernet (RoCE), iWARP uses transport_type
        // any_device_is_iwarp() checks node_type / transport_type internally
        if d.name().starts_with("siw") {
            found_iwarp = true;
        }
    }

    if found_iwarp {
        assert!(
            is_iwarp,
            "siw device present but any_device_is_iwarp() returned false"
        );
    }
    // Note: is_iwarp can be true without siw if other iWARP devices exist

    println!("iwarp_detection passed! (iwarp={is_iwarp})");
}
