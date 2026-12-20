use super::*;
use rdma_io::mr::AccessFlags;
use rdma_io::qp::QpInitAttr;

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn safe_v3_immediate_messages_and_doorbells() {
    use rdma_io::Error;
    use rdma_io::v3::{PostError, RecvEvent, RemoteAccess, op};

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
async fn safe_v3_registered_words_independent_reads_and_retirement() {
    use futures_util::FutureExt;
    use rdma_io::Error;
    use rdma_io::v3::{RegisteredWords, RemoteAccess};

    run_v3_modes(require_v3_device!(), async |handle, progress| {
        let (reader, owner) = explicit_pair(&handle).await;
        assert!(matches!(
            RegisteredWords::register(owner.pd(), &[]),
            Err(Error::InvalidArg(_))
        ));
        let foreign = RegisteredWords::register(reader.pd(), &[0]).unwrap();
        assert!(matches!(
            owner.publish_words(foreign),
            Err(Error::InvalidArg(_))
        ));
        let memory = RegisteredWords::register(owner.pd(), &[7, 0]).unwrap();
        assert_eq!(owner.outstanding_exports(), 0);
        let grant = owner.publish_words(memory).unwrap();
        let remote = grant.descriptor();
        assert_eq!(remote.access(), RemoteAccess::Read);
        assert_eq!(remote.capacity(), 8);
        assert!(matches!(grant.store(2, 1), Err(Error::InvalidArg(_))));

        let sample = RegisteredBuf::register(reader.pd(), vec![0; 4]).unwrap();
        let (read, sample) = reader.read(sample, remote, 0).await;
        read.unwrap();
        assert_eq!(sample.as_slice(), 7u32.to_ne_bytes());
        grant.store(1, u32::MAX).unwrap();
        grant.store(0, 42).unwrap();
        let (read, sample) = reader.read(sample, remote, 4).await;
        read.unwrap();
        assert_eq!(sample.as_slice(), u32::MAX.to_ne_bytes());
        let (read, sample) = reader.read(sample, remote, 0).await;
        read.unwrap();
        assert_eq!(sample.as_slice(), 42u32.to_ne_bytes());

        let larger = RegisteredWords::register(owner.pd(), &[0; 128]).unwrap();
        let other = owner.publish_words(larger).unwrap();
        other.store(127, 99).unwrap();
        let id = other.id();
        let region = other.descriptor();
        drop(other);
        let (read, sample) = reader.read(sample, region, 127 * 4).await;
        read.unwrap();
        assert_eq!(sample.as_slice(), 99u32.to_ne_bytes());

        owner.request_close();
        assert!(grant.reclaim().now_or_never().is_none());
        assert_eq!(owner.outstanding_exports(), 2);
        owner.retired().await.unwrap();
        grant.reclaim().await.unwrap();
        owner.reclaim_words(id).await.unwrap();
        assert_eq!(owner.outstanding_exports(), 0);
        reader.retired().await.unwrap();
        handle.shutdown();
        progress.await.unwrap().unwrap();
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
            assert!(matches!(
                rdma_io::v3::RegisteredWords::register(server.pd(), &[0; 16384]),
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
