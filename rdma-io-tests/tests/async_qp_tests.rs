//! Legacy atomic verbs and CM lifecycle. SEND/RECV and READ/WRITE are
//! exercised through the v3 API in `safe_api_tests`.

use std::sync::Arc;

use rdma_io::async_cm::AsyncCmId;
use rdma_io::async_cq::AsyncCq;
use rdma_io::async_qp::AsyncQp;
use rdma_io::cm::ConnParam;
use rdma_io::comp_channel::CompletionChannel;
use rdma_io::cq::CompletionQueue;
use rdma_io::mr::AccessFlags;
use rdma_io::pd::ProtectionDomain;
use rdma_io::qp::QpInitAttr;
use rdma_io::wr::QpType;
use rdma_io_tests::require_atomics;
use rdma_io_tests::require_no_iwarp;

use rdma_io_tests::test_helpers::connect_addr_for;

fn default_qp_attr() -> QpInitAttr {
    QpInitAttr {
        qp_type: QpType::Rc,
        max_send_wr: 16,
        max_recv_wr: 16,
        max_send_sge: 1,
        max_recv_sge: 1,
        ..Default::default()
    }
}

/// Holds resources that must stay alive while AsyncQp is in use.
///
/// Drop order (by field declaration): aqp (QP + CQ), pd, _cm (CM ID + EventChannel).
struct AsyncEndpoint {
    aqp: AsyncQp,
    pd: Arc<ProtectionDomain>,
    _cm: AsyncCmId,
}

/// Set up a connected server+client pair using async CM.
/// Returns (server_endpoint, client_endpoint) ready for async verb posting.
async fn setup_connection() -> (AsyncEndpoint, AsyncEndpoint) {
    let listener = rdma_io_tests::test_helpers::bind_listener_with_retry().await;
    let connect_addr = connect_addr_for(listener.local_addr());

    let server_handle = tokio::spawn(async move {
        // Two-phase accept: get request, set up QP, then complete
        let conn_id = listener.get_request().await.unwrap();

        let pd = conn_id.alloc_pd().unwrap();
        let ctx = conn_id.verbs_context().unwrap();
        let send_cq = AsyncCq::create_tokio(ctx.clone(), 16).unwrap();
        let recv_cq = AsyncCq::create_tokio(ctx, 16).unwrap();

        let cmqp = conn_id
            .create_qp_with_cq(
                &pd,
                &default_qp_attr(),
                Some(send_cq.cq()),
                Some(recv_cq.cq()),
            )
            .unwrap();

        let async_cm = listener
            .complete_accept(conn_id, &ConnParam::default())
            .await
            .unwrap();

        let aqp = AsyncQp::new(cmqp, send_cq, recv_cq);

        AsyncEndpoint {
            aqp,
            pd,
            _cm: async_cm,
        }
    });

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let client_handle = tokio::spawn(async move {
        // Retry the full handshake — siw/rxe can transiently reject connect.
        let (async_cm, (pd, aqp)) =
            rdma_io_tests::test_helpers::connect_client_with_retry(&connect_addr, |cm| {
                let pd = cm.alloc_pd().unwrap();
                let ctx = cm.verbs_context().unwrap();
                let send_cq = AsyncCq::create_tokio(ctx.clone(), 16).unwrap();
                let recv_cq = AsyncCq::create_tokio(ctx, 16).unwrap();
                let cmqp = cm
                    .create_qp_with_cq(
                        &pd,
                        &default_qp_attr(),
                        Some(send_cq.cq()),
                        Some(recv_cq.cq()),
                    )
                    .unwrap();
                let aqp = AsyncQp::new(cmqp, send_cq, recv_cq);
                (pd, aqp)
            })
            .await;

        AsyncEndpoint {
            aqp,
            pd,
            _cm: async_cm,
        }
    });

    let (server_res, client_res) = tokio::join!(server_handle, client_handle);
    (server_res.unwrap(), client_res.unwrap())
}

/// Access flags for remote-accessible MRs including atomics.
const REMOTE_ATOMIC_ACCESS: AccessFlags = AccessFlags::LOCAL_WRITE
    .union(AccessFlags::REMOTE_READ)
    .union(AccessFlags::REMOTE_WRITE)
    .union(AccessFlags::REMOTE_ATOMIC);

/// Test: Compare-and-Swap atomic operation.
///
/// Client performs CAS on server's MR. The remote 8-byte value starts at 0.
/// CAS(compare=0, swap=42) should succeed, setting it to 42 and returning 0.
/// A second CAS(compare=0, swap=99) should fail (value is now 42, not 0),
/// returning the current value 42.
#[test_log::test(tokio::test(flavor = "multi_thread", worker_threads = 2))]
async fn async_qp_atomic_compare_and_swap() {
    require_no_iwarp!();
    require_atomics!();
    let (server, client) = setup_connection().await;

    // Server MR with remote atomic access — 8 bytes for one u64, initialized to 0
    let server_data_mr = server
        .pd
        .reg_mr_owned(vec![0u8; 8], REMOTE_ATOMIC_ACCESS)
        .unwrap();
    let remote_info = server_data_mr.to_remote();

    // Client's local buffer for atomic result (must hold 8 bytes)
    let client_result_mr = client
        .pd
        .reg_mr_owned(vec![0u8; 8], AccessFlags::LOCAL_WRITE)
        .unwrap();

    // CAS #1: compare=0, swap=42 → should succeed (remote is 0)
    let wc = client
        .aqp
        .compare_and_swap(&client_result_mr, 0, &remote_info, 0, 0, 42, 200)
        .await
        .unwrap();
    assert!(wc.is_success(), "CAS #1 failed: {:?}", wc.status());

    // Result buffer should contain old value (0)
    let old_val = u64::from_le_bytes(client_result_mr.as_slice()[..8].try_into().unwrap());
    assert_eq!(old_val, 0, "CAS #1 should return old value 0");

    // Server MR should now be 42
    let server_val = u64::from_le_bytes(server_data_mr.as_slice()[..8].try_into().unwrap());
    assert_eq!(server_val, 42, "Server MR should be 42 after CAS");

    // CAS #2: compare=0, swap=99 → should fail (remote is 42, not 0)
    let wc = client
        .aqp
        .compare_and_swap(&client_result_mr, 0, &remote_info, 0, 0, 99, 201)
        .await
        .unwrap();
    assert!(wc.is_success(), "CAS #2 failed: {:?}", wc.status());

    // Result should contain current value (42), not 0
    let old_val = u64::from_le_bytes(client_result_mr.as_slice()[..8].try_into().unwrap());
    assert_eq!(old_val, 42, "CAS #2 should return current value 42");

    // Server MR should still be 42 (CAS didn't match)
    let server_val = u64::from_le_bytes(server_data_mr.as_slice()[..8].try_into().unwrap());
    assert_eq!(server_val, 42, "Server MR should still be 42");

    println!("async_qp_atomic_compare_and_swap passed!");
}

/// Test: Fetch-and-Add atomic operation.
///
/// Client performs FAA on server's MR. The remote 8-byte value starts at 10.
/// FAA(add=5) should return 10 and set remote to 15.
/// FAA(add=100) should return 15 and set remote to 115.
#[test_log::test(tokio::test(flavor = "multi_thread", worker_threads = 2))]
async fn async_qp_atomic_fetch_and_add() {
    require_no_iwarp!();
    require_atomics!();
    let (server, client) = setup_connection().await;

    // Server MR initialized to 10 (little-endian u64)
    let mut init_data = vec![0u8; 8];
    init_data[..8].copy_from_slice(&10u64.to_le_bytes());
    let server_data_mr = server
        .pd
        .reg_mr_owned(init_data, REMOTE_ATOMIC_ACCESS)
        .unwrap();
    let remote_info = server_data_mr.to_remote();

    // Client result buffer
    let client_result_mr = client
        .pd
        .reg_mr_owned(vec![0u8; 8], AccessFlags::LOCAL_WRITE)
        .unwrap();

    // FAA #1: add 5 → should return 10, remote becomes 15
    let wc = client
        .aqp
        .fetch_and_add(&client_result_mr, 0, &remote_info, 0, 5, 300)
        .await
        .unwrap();
    assert!(wc.is_success(), "FAA #1 failed: {:?}", wc.status());

    let old_val = u64::from_le_bytes(client_result_mr.as_slice()[..8].try_into().unwrap());
    assert_eq!(old_val, 10, "FAA #1 should return old value 10");

    let server_val = u64::from_le_bytes(server_data_mr.as_slice()[..8].try_into().unwrap());
    assert_eq!(server_val, 15, "Server should be 15 after FAA(+5)");

    // FAA #2: add 100 → should return 15, remote becomes 115
    let wc = client
        .aqp
        .fetch_and_add(&client_result_mr, 0, &remote_info, 0, 100, 301)
        .await
        .unwrap();
    assert!(wc.is_success(), "FAA #2 failed: {:?}", wc.status());

    let old_val = u64::from_le_bytes(client_result_mr.as_slice()[..8].try_into().unwrap());
    assert_eq!(old_val, 15, "FAA #2 should return old value 15");

    let server_val = u64::from_le_bytes(server_data_mr.as_slice()[..8].try_into().unwrap());
    assert_eq!(server_val, 115, "Server should be 115 after FAA(+100)");

    let other = client
        .pd
        .reg_mr_owned(vec![0u8; 8], AccessFlags::LOCAL_WRITE)
        .unwrap();
    let (a, b) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::try_join!(
            client
                .aqp
                .fetch_and_add(&client_result_mr, 0, &remote_info, 0, 1, 302),
            client.aqp.fetch_and_add(&other, 0, &remote_info, 0, 1, 303),
        )
    })
    .await
    .expect("concurrent atomics lost a completion")
    .unwrap();
    assert!(a.is_success() && b.is_success());
    assert_eq!((a.wr_id(), b.wr_id()), (302, 303));
    let mut old = [&client_result_mr, &other]
        .map(|mr| u64::from_le_bytes(mr.as_slice()[..8].try_into().unwrap()));
    old.sort_unstable();
    assert_eq!(old, [115, 116]);

    println!("async_qp_atomic_fetch_and_add passed!");
}

// --- Async CM lifecycle tests ---

/// Test: async disconnect — client disconnects, server detects via next_event.
#[test_log::test(tokio::test(flavor = "multi_thread", worker_threads = 2))]
async fn async_cm_disconnect() {
    let listener = rdma_io_tests::test_helpers::bind_listener_with_retry().await;
    let connect_addr = connect_addr_for(listener.local_addr());

    // Server: two-phase accept, keep AsyncCmId alive for event monitoring
    let server_handle = tokio::spawn(async move {
        let conn_id = listener.get_request().await.unwrap();

        let pd = conn_id.alloc_pd().unwrap();
        let ctx = conn_id.verbs_context().unwrap();
        let comp_ch = CompletionChannel::new(&ctx).unwrap();
        let cq = CompletionQueue::with_comp_channel(ctx, 16, &comp_ch).unwrap();
        let _cmqp = conn_id
            .create_qp_with_cq(&pd, &default_qp_attr(), Some(&cq), Some(&cq))
            .unwrap();

        let server_cm = listener
            .complete_accept(conn_id, &ConnParam::default())
            .await
            .unwrap();

        // Wait for disconnect event
        let event = server_cm.next_event().await.unwrap();
        let etype = event.event_type();
        event.ack();
        assert_eq!(
            etype,
            rdma_io::cm::CmEventType::Disconnected,
            "expected Disconnected, got {etype:?}"
        );
        println!("  server: received Disconnected event");
        // _cmqp drops here → rdma_destroy_qp before CQ/PD/CmId
    });

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // Client: connect then async disconnect
    let client_handle = tokio::spawn(async move {
        // Retry the full handshake — siw/rxe can transiently reject connect.
        // Tuple order keeps the QP dropped before its CQ/PD/CmId.
        let (client_cm, _resources) =
            rdma_io_tests::test_helpers::connect_client_with_retry(&connect_addr, |cm| {
                let pd = cm.alloc_pd().unwrap();
                let ctx = cm.verbs_context().unwrap();
                let comp_ch = CompletionChannel::new(&ctx).unwrap();
                let cq = CompletionQueue::with_comp_channel(ctx, 16, &comp_ch).unwrap();
                let cmqp = cm
                    .create_qp_with_cq(&pd, &default_qp_attr(), Some(&cq), Some(&cq))
                    .unwrap();
                (cmqp, cq, comp_ch, pd)
            })
            .await;
        println!("  client: connected, disconnecting...");

        // Graceful async disconnect — await DISCONNECTED event
        client_cm.disconnect_async().await.unwrap();
        println!("  client: async disconnect complete");
        // _resources drops here → rdma_destroy_qp before CQ/PD/CmId
    });

    let (server_res, client_res) = tokio::join!(server_handle, client_handle);
    server_res.unwrap();
    client_res.unwrap();

    println!("async_cm_disconnect passed!");
}
