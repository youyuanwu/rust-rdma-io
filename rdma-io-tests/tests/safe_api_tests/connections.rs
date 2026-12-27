use super::*;
use rdma_io::v3::ReceivedBuf;

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_resolved_context_survives_probe_and_device_list_drop() {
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
async fn safe_v3_cm_private_data_and_early_remote_write() {
    use rdma_io::v3::stream::rrsocket::{decode_handshake, encode_handshake};
    use rdma_io::v3::{CmHandshake, RecvEvent, SharedRegisteredMemory, op};

    run_v3_modes(require_v3_device!(ib), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        let mut outgoing = std::pin::pin!(retry_addr_in_use("v3 CM data", || async {
            let client = handle.prepare_connect(addr, QueueDepths::default()).await?;
            assert!(client.request().is_none());
            let table =
                client.publish_shared(SharedRegisteredMemory::register(client.pd(), 32)?)?;
            let data =
                client.publish_shared(SharedRegisteredMemory::register(client.pd(), 8192)?)?;
            let slot = RegisteredBuf::register(client.pd(), vec![0])?;
            let recv = client.try_submit(op::Recv::new(slot)).unwrap();
            let request = encode_handshake(table.descriptor(), data.descriptor(), 1)?;
            let (qp, response) = client.establish_with_handshake(request).await?;
            Ok((qp, response, table, data, recv))
        }));
        let pending = tokio::select! {
            result = listener.prepare_accept(QueueDepths::default()) => result.unwrap(),
            _ = &mut outgoing => panic!("connector finished before accept"),
        };
        let request = pending.request().unwrap();
        let peer = decode_handshake(&request.private_data).unwrap();
        assert_eq!(peer.credits, 1);
        assert_eq!(peer.first_half.capacity(), 4096);
        let response = CmHandshake {
            params: request.params.clone(),
            flow_control: request.flow_control,
            private_data: b"ready".to_vec(),
        };
        let (server, original) = pending.establish_with_handshake(response).await.unwrap();
        assert_eq!(decode_handshake(&original.private_data).unwrap(), peer);

        // The connector's driver progresses, but the application has not
        // polled its establishment future since the request arrived.
        let src = RegisteredBuf::register(server.pd(), b"ping".to_vec()).unwrap();
        server
            .write_with_imm(src, peer.first_half, 0, 4u32.to_be())
            .await
            .0
            .unwrap();
        let (client, response, table, data, recv) = outgoing.await.unwrap();
        assert!(response.private_data.starts_with(b"ready"));
        assert_eq!(
            recv.await.0.unwrap(),
            RecvEvent::RemoteWrite {
                len: 4,
                imm: 4u32.to_be()
            }
        );
        let mut bytes = [0; 4];
        data.read_into(0, &mut bytes).unwrap();
        assert_eq!(&bytes, b"ping");
        client.close().await.unwrap();
        server.closed().await;
        table.reclaim().await.unwrap();
        data.reclaim().await.unwrap();
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_cancelled_accept_retires_prepared_grant_and_rejects_child() {
    use futures_util::FutureExt;
    use rdma_io::v3::{CmHandshake, SharedRegisteredMemory};

    run_v3_modes(require_v3_device!(ib), async |handle, progress| {
        let listener = listen_v3(&handle).await;
        let addr = connect_addr_for(Some(listener.local_addr()));
        let cancel = async {
            let pending = listener
                .prepare_accept(QueueDepths::default())
                .await
                .unwrap();
            let memory = SharedRegisteredMemory::register(pending.pd(), 32).unwrap();
            let grant = pending.publish_shared(memory).unwrap();
            // Cancel after queueing the response but before the driver runs.
            assert!(
                pending
                    .establish_with_handshake(CmHandshake::default())
                    .now_or_never()
                    .is_none()
            );
            grant.reclaim().await.unwrap();
        };
        let (result, ()) = tokio::join!(connect_v3(&handle, addr), cancel);
        assert!(result.is_err());
        let (client, server) =
            tokio::try_join!(connect_v3(&handle, addr), listener.accept()).unwrap();
        client.close().await.unwrap();
        server.closed().await;
        handle.shutdown();
        progress.await.unwrap().unwrap();
    })
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_cm_send_recv_echo() {
    use futures_util::FutureExt;
    use rdma_io::v3::{CloseReason, PostError, RecvEvent, op};

    let ctx = require_v3_device!();
    run_v3_modes(ctx, async |handle, progress| {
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
        let ((client, response), (server, request)) = tokio::try_join!(outgoing, incoming).unwrap();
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
        let (other, peer) = tokio::try_join!(connect_v3(&handle, addr), listener.accept()).unwrap();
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
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_shared_close_delivers_receives_beyond_one_batch() {
    let ctx = require_v3_device!();
    for mode in [CompletionMode::SharedFd, CompletionMode::BusyPoll] {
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
async fn safe_v3_managed_receives_repost_after_echo() {
    use futures_util::{FutureExt, StreamExt};
    use rdma_io::v3::{PostError, op};

    let ctx = require_v3_device!();
    run_v3_modes(ctx, async |handle, progress| {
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
    .await;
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
    run_v3_modes(ctx, async |handle, progress| {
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
    .await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_graceful_drain_reposts_returned_receives() {
    use futures_util::FutureExt;
    use rdma_io::v3::{CloseReason, op};

    // RXE retries a SEND without a matching receive. iWARP need not do so.
    let ctx = require_v3_device!(ib);
    run_v3_modes(ctx, async |handle, progress| {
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
    .await;
}
