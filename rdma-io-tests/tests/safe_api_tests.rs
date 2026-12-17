//! Safe API (rdma-io) integration tests against software RDMA devices (siw/rxe).

use rdma_io::device;
use rdma_io::mr::AccessFlags;
use rdma_io::qp::QpInitAttr;
use rdma_io::v3::{PoolConfig, RdmaBuf, RdmaBufMut, RegisteredBuf, RegisteredBufPool};
use rdma_io::wc::WorkCompletion;
use rdma_io::wr::QpType;
use rdma_io_tests::require_software_rdma;
use std::sync::Arc;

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
    // Local registration needs no loopback connection and also works on hardware.
    let pd = require_rdma_device().alloc_pd().unwrap();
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
    let pd = require_rdma_device().alloc_pd().unwrap();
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

fn software_cm_context() -> Arc<device::Context> {
    let devices = rdma_io::cm::RdmaCmDeviceList::new().unwrap();
    let name = devices
        .device_names()
        .into_iter()
        .find(|name| name.starts_with("siw") || name.starts_with("rxe"))
        .expect("software CM context");
    devices.context_by_name(&name).unwrap()
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_cm_send_recv_echo() {
    use futures_util::FutureExt;
    use rdma_io::v3::{
        CloseReason, CompletionMode, PostError, RdmaDriver, RecvEvent, TokioReactor, op,
    };
    use rdma_io_tests::test_helpers::{bind_addr, connect_addr_for};
    use std::time::Duration;

    require_software_rdma!();
    let ctx = software_cm_context();
    for mode in [CompletionMode::Fd, CompletionMode::BusyPoll] {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (handle, driver) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .completion_mode(mode)
                .build(ctx.clone())
                .unwrap();
            let progress = tokio::spawn(driver.run());
            let listener = handle.listen(bind_addr()).await.unwrap();
            let addr = connect_addr_for(Some(listener.local_addr()));
            let client = handle.prepare_connect(addr).await.unwrap();
            let response = RegisteredBuf::register(client.pd(), vec![0; 64]).unwrap();
            let response = client.try_submit(op::Recv::new(response)).unwrap();
            let incoming = async {
                let server = listener.prepare_accept().await?;
                let request = RegisteredBuf::register(server.pd(), vec![0; 64])?;
                let request = server.try_submit(op::Recv::new(request)).unwrap();
                Ok::<_, rdma_io::Error>((server.connect().await?, request))
            };
            let (client, (server, request)) = tokio::try_join!(client.connect(), incoming).unwrap();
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
            let (other, peer) = tokio::try_join!(handle.connect(addr), listener.accept()).unwrap();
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
async fn safe_v3_managed_receives_repost_after_echo() {
    use futures_util::{FutureExt, StreamExt};
    use rdma_io::v3::{CompletionMode, PostError, RdmaDriver, TokioReactor, op};
    use rdma_io_tests::test_helpers::{bind_addr, connect_addr_for};
    use std::time::Duration;

    require_software_rdma!();
    let ctx = software_cm_context();
    for mode in [CompletionMode::Fd, CompletionMode::BusyPoll] {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (handle, driver) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .completion_mode(mode)
                .build(ctx.clone())
                .unwrap();
            let progress = tokio::spawn(driver.run());
            let listener = handle.listen(bind_addr()).await.unwrap();
            let addr = connect_addr_for(Some(listener.local_addr()));
            let config = PoolConfig {
                buffer_size: 64,
                buffer_count: 1,
            };
            let (client, server) = tokio::try_join!(
                handle.connect_with_receive_pool(
                    addr,
                    PoolConfig {
                        buffer_count: 2,
                        ..config
                    }
                ),
                listener.accept_with_receive_pool(config),
            )
            .unwrap();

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

/// Verify iWARP device detection matches the `require_no_iwarp!` macro behavior.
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
