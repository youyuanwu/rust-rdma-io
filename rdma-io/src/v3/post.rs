//! Direct, single-WR posting. The caller owns the operation until admission;
//! from then on the registry retains the buffer independently of the ticket.

use std::fmt;
use std::sync::Weak;
use std::sync::atomic::{AtomicBool, Ordering};

use rdma_io_sys::{ibv_recv_wr, ibv_send_wr};

use super::cm::VerbsQp;
use super::op::private::{Direction, Prepared};
use super::registry::{Lane, LaneKey, LaneOp, Limits, Posting, Registry, Token};
use super::{Operation, Submitted};
use crate::pd::ProtectionDomain;
use crate::wc::WorkCompletion;
use crate::wr::{RecvWr, SendFlags, SendWr};
use crate::{Error, Result};

/// Immediate submission failure. Only `Rejected` is safe to retry.
#[derive(thiserror::Error)]
pub enum PostError<Op> {
    /// Admission failed or the provider identified this WR as unposted.
    #[error("operation rejected: {0}")]
    Rejected(Error, Op),
    /// The driver must supervise a fault; the input cannot be returned for retry.
    #[error("posting fault: {0}")]
    Fault(Error),
}

impl<Op> fmt::Debug for PostError<Op> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejected(err, _) => f.debug_tuple("Rejected").field(err).finish(),
            Self::Fault(err) => f.debug_tuple("Fault").field(err).finish(),
        }
    }
}

type PostResult<Op> = std::result::Result<Submitted<Op>, PostError<Op>>;

pub(super) trait Target: Send + Sync {
    fn qp_num(&self) -> u32;
    fn pd(&self) -> &ProtectionDomain;

    /// # Safety
    /// The WR and its SGE must be valid for the call. The registry must
    /// retain registered memory until completion, exclusively writable for READ and atomics.
    unsafe fn post_send(&self, wr: &mut ibv_send_wr, bad: &mut *mut ibv_send_wr) -> i32;

    /// # Safety
    /// As for SEND, but the registration must be exclusively writable.
    unsafe fn post_recv(&self, wr: &mut ibv_recv_wr, bad: &mut *mut ibv_recv_wr) -> i32;
}

impl Target for VerbsQp {
    fn qp_num(&self) -> u32 {
        self.qp_num()
    }

    fn pd(&self) -> &ProtectionDomain {
        self.pd()
    }

    unsafe fn post_send(&self, wr: &mut ibv_send_wr, bad: &mut *mut ibv_send_wr) -> i32 {
        unsafe { self.handle().post_send(wr, bad) }
    }

    unsafe fn post_recv(&self, wr: &mut ibv_recv_wr, bad: &mut *mut ibv_recv_wr) -> i32 {
        unsafe { self.handle().post_recv(wr, bad) }
    }
}

pub(super) struct Submitter<Q> {
    pub(super) qp: Q,
    pub(super) registry: Registry,
    pub(super) flushed: AtomicBool,
    pub(super) atomic_responder: AtomicBool,
}

impl<Q: Target> Submitter<Q> {
    pub(super) fn new(qp: Q, send: Limits, recv: Limits) -> Self {
        Self {
            registry: Registry::new(qp.qp_num(), send, recv),
            flushed: AtomicBool::new(false),
            atomic_responder: AtomicBool::new(false),
            qp,
        }
    }

    fn prepare<Op: Operation>(
        &self,
        mut op: Op,
    ) -> std::result::Result<(Op, Prepared), PostError<Op>> {
        match op.prepare(self.qp.pd()) {
            Ok(prepared) => Ok((op, prepared)),
            Err(error) => Err(PostError::Rejected(error, op)),
        }
    }

    pub(super) fn try_post<Op: Operation>(&self, op: Op) -> PostResult<Op> {
        let (op, prepared) = self.prepare(op)?;
        let posting = self
            .registry
            .try_register(op)
            .map_err(|(error, op)| PostError::Rejected(error, op))?;
        self.issue(posting, prepared)
    }

    pub(super) fn try_post_lane<Op: LaneOp>(
        &self,
        lane: &Lane<Op>,
        op: Op,
    ) -> std::result::Result<LaneKey<Op>, PostError<Op>> {
        let (op, prepared) = self.prepare(op)?;
        let posting = self
            .registry
            .try_register_lane(lane, op)
            .map_err(|(error, op)| PostError::Rejected(error, op))?;
        self.issue(posting, prepared)
    }

    /// Wait only for admission. There is no suspension point between
    /// publishing the route, calling verbs and resolving the posting token.
    pub(super) async fn post<Op: Operation>(target: &Weak<Self>, op: Op) -> PostResult<Op> {
        let Some(qp) = target.upgrade() else {
            return Err(PostError::Rejected(
                Error::ConnectionFault("QP retired"),
                op,
            ));
        };
        let (op, prepared) = qp.prepare(op)?;
        let op = match qp.registry.try_register(op) {
            Ok(posting) => return qp.issue(posting, prepared),
            Err((Error::WouldBlock, op)) => op,
            Err((error, op)) => return Err(PostError::Rejected(error, op)),
        };
        // A suspended capacity waiter must not keep a removed device's CM ID
        // alive. Only the short synchronous posting call needs the QP itself.
        let registry = qp.registry.clone();
        drop(qp);
        let posting = registry
            .register(op)
            .await
            .map_err(|(error, op)| PostError::Rejected(error, op))?;
        let Some(qp) = target.upgrade() else {
            let op = posting.unposted().map_err(PostError::Fault)?;
            return Err(PostError::Rejected(
                Error::ConnectionFault("QP retired"),
                op,
            ));
        };
        qp.issue(posting, prepared)
    }

    fn issue<T: Token>(
        &self,
        posting: Posting<'_, T>,
        prepared: Prepared,
    ) -> std::result::Result<T, PostError<T::Op>> {
        let id = posting.wr_id();
        let (ret, rejected) = match <T::Op as super::op::private::Sealed<_>>::KIND
            .send_opcode(prepared.imm)
        {
            Some(opcode) => {
                let mut request = SendWr::new(id, opcode).flags(SendFlags::SIGNALED);
                if let Some((addr, rkey)) = prepared.remote {
                    request = match prepared.atomic {
                        Some((compare_add, swap)) => request.atomic(addr, rkey, compare_add, swap),
                        None => request.rdma(addr, rkey),
                    };
                }
                // SAFETY: post_stack borrows the SGEs through the call, and
                // the registry retains the DMA payload through completion.
                let post = |wr: &mut ibv_send_wr, bad: &mut *mut ibv_send_wr| unsafe {
                    self.qp.post_send(wr, bad)
                };
                match (prepared.sge, prepared.second) {
                    (Some(first), Some(second)) => request.post_stack(&mut [first, second], post),
                    (mut first, None) => request.post_stack(first.as_mut_slice(), post),
                    (None, Some(_)) => unreachable!("second SGE requires the first"),
                }
            }
            None => {
                // SAFETY: as for SEND, with an exclusive destination lease.
                RecvWr::post_single(id, prepared.sge, |wr, bad| unsafe {
                    self.qp.post_recv(wr, bad)
                })
            }
        };
        let Err(error) = crate::error::from_errno_code(ret) else {
            return posting.posted().map_err(PostError::Fault);
        };

        // ibv_post_* returns an errno value, not an admission signal.
        let error = Error::Verbs(error);
        if rejected {
            match posting.unposted() {
                Ok(op) => return Err(PostError::Rejected(error, op)),
                Err(fault) => {
                    self.stop();
                    return Err(PostError::Fault(fault));
                }
            }
        }
        // No matching bad_wr: retain the route as potentially posted. Only a
        // terminal CQE can release the buffer, even though no ticket escapes.
        self.stop();
        posting.uncertain().map_err(PostError::Fault)?;
        Err(PostError::Fault(error))
    }
}

impl<Q> Submitter<Q> {
    pub(super) fn dispatch(&self, direction: Direction, wc: WorkCompletion) -> Result<()> {
        if wc.status_raw() == rdma_io_sys::IBV_WC_WR_FLUSH_ERR && !self.flushed() {
            // Either CQ can report the first flush. Close admission before
            // dispatch publishes this completion or wakes its ticket.
            self.stop();
            self.flushed.store(true, Ordering::Release);
        }
        self.registry.dispatch(direction, wc)
    }

    pub(super) fn flushed(&self) -> bool {
        self.flushed.load(Ordering::Acquire)
    }

    pub(super) fn stop(&self) {
        self.registry.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qp::QueuePair;
    use crate::v3::{PoolConfig, RdmaBuf, RdmaBufMut, RegisteredBuf, RegisteredBufPool, op};
    use futures::FutureExt;
    use rdma_io_sys::ibv_sge;
    use std::sync::{Arc, Mutex};

    const LIMITS: Limits = Limits {
        depth: 1,
        operations: 2,
    };

    struct Recording {
        pd: Arc<ProtectionDomain>,
        requests: Mutex<Vec<(u64, Option<ibv_sge>)>>,
        reject: Option<bool>,
    }

    impl Recording {
        fn new(pd: Arc<ProtectionDomain>) -> Self {
            Self {
                pd,
                requests: Mutex::default(),
                reject: None,
            }
        }

        fn record(&self, id: u64, list: *mut ibv_sge, count: i32) {
            assert_eq!(count, i32::from(!list.is_null()));
            // SAFETY: copy the submitter's stack SGE during the synchronous post only.
            let sge = unsafe { list.as_ref().copied() };
            self.requests.lock().unwrap().push((id, sge));
        }
    }

    impl Target for Recording {
        fn pd(&self) -> &ProtectionDomain {
            &self.pd
        }
        fn qp_num(&self) -> u32 {
            17
        }

        unsafe fn post_send(&self, wr: &mut ibv_send_wr, bad: &mut *mut ibv_send_wr) -> i32 {
            assert!(wr.next.is_null());
            assert_eq!(wr.opcode, rdma_io_sys::IBV_WR_SEND);
            assert_eq!(wr.send_flags, rdma_io_sys::IBV_SEND_SIGNALED);
            self.record(wr.wr_id, wr.sg_list, wr.num_sge);
            if let Some(confirmed) = self.reject {
                if confirmed {
                    *bad = wr;
                }
                return libc::ENOMEM;
            }
            0
        }

        unsafe fn post_recv(&self, wr: &mut ibv_recv_wr, _: &mut *mut ibv_recv_wr) -> i32 {
            assert!(wr.next.is_null());
            self.record(wr.wr_id, wr.sg_list, wr.num_sge);
            0
        }
    }

    fn completion(id: u64, opcode: u32, len: u32) -> WorkCompletion {
        let mut wc = WorkCompletion::default();
        wc.inner.qp_num = 17;
        wc.inner.wr_id = id;
        wc.inner.opcode = opcode;
        wc.inner.byte_len = len;
        wc
    }

    fn loopback_qp(
        pd: &Arc<ProtectionDomain>,
        send_cq: &Arc<crate::cq::CompletionQueue>,
        recv_cq: &Arc<crate::cq::CompletionQueue>,
    ) -> QueuePair {
        use crate::qp::QpInitAttr;

        let qp = pd
            .create_qp(
                send_cq,
                recv_cq,
                &QpInitAttr {
                    sq_sig_all: false,
                    ..QpInitAttr::default()
                },
            )
            .unwrap();
        connect_loopback(&qp, pd);
        qp
    }

    fn connect_loopback(qp: &QueuePair, pd: &ProtectionDomain) {
        qp.to_init(1, 0, 0).unwrap();
        qp.to_rtr(qp.qp_num(), 0, &pd.context().query_gid(1, 0).unwrap(), 1)
            .unwrap();
        qp.to_rts(0).unwrap();
    }

    #[test_log::test]
    fn live_rxe_send_recv() {
        use crate::comp_channel::CompletionChannel;
        use crate::cq::CompletionQueue;
        use crate::v3::completion::CompletionDriver;
        use std::time::{Duration, Instant};

        let ctx = require_rdma_device!(rxe);
        let pd = ctx.alloc_pd().unwrap();
        let channel = Arc::new(CompletionChannel::new(&ctx).unwrap());
        let new_cq =
            || CompletionQueue::with_shared_channel(ctx.clone(), 16, channel.clone()).unwrap();
        let send_cq = new_cq();
        let recv_cq = new_cq();
        let qp = loopback_qp(&pd, &send_cq, &recv_cq);
        send_cq.req_notify(false).unwrap();
        recv_cq.req_notify(false).unwrap();
        let mut driver = CompletionDriver::new(send_cq, recv_cq).unwrap();
        let submitter = driver.attach(VerbsQp::Raw(qp), LIMITS, LIMITS).unwrap();
        let mut dst = RegisteredBuf::register(&pd, vec![0; 64]).unwrap();
        dst.set_len(0).unwrap();
        let src = RegisteredBuf::register(&pd, b"-ping-".to_vec()).unwrap();
        let recv = submitter.try_post(op::Recv::new(dst)).unwrap();
        let send = submitter.try_post(op::Send::new(src.slice(1..5))).unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut reaped = 0;
        while reaped < 2 {
            reaped += driver.sweep().unwrap();
            assert!(
                Instant::now() < deadline,
                "timeout waiting for loopback completions"
            );
            std::thread::yield_now();
        }
        driver.retire(submitter.registry.qp_num()).unwrap();
        send.now_or_never().unwrap().0.unwrap();
        let (result, dst) = recv.now_or_never().unwrap();
        result.unwrap();
        assert_eq!(dst.as_slice(), b"ping");

        let (send_cq, recv_cq) = driver.cqs();
        let mut notified = (false, false);
        while notified != (true, true) {
            assert!(
                Instant::now() < deadline,
                "timeout waiting for CQ notifications"
            );
            match channel.get_cq_event() {
                Ok(event) if event.matches(send_cq) => {
                    assert!(!notified.0);
                    notified.0 = true;
                    event.ack();
                }
                Ok(event) => {
                    assert!(event.matches(recv_cq) && !notified.1);
                    notified.1 = true;
                    // Exercise acknowledgement by Drop on the receive CQ.
                }
                Err(Error::Verbs(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::yield_now()
                }
                Err(error) => panic!("CQ notification failed: {error}"),
            }
        }
    }

    #[cfg(feature = "tokio")]
    #[test_log::test(tokio::test(flavor = "current_thread"))]
    async fn fd_stale_id_does_not_abandon_other_completions() {
        use crate::qp::QpInitAttr;
        use crate::v3::{CloseReason, CompletionMode, RdmaDriver, TokioReactor};
        use crate::wr::WrOpcode;

        let ctx = require_rdma_device!(rxe);
        let pd = ctx.alloc_pd().unwrap();
        for mode in [CompletionMode::Fd, CompletionMode::SHARED_FD] {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                let (handle, driver) = RdmaDriver::builder()
                    .reactor(TokioReactor)
                    .completion_mode(mode)
                    .build(ctx.clone())
                    .unwrap();
                let progress = tokio::spawn(driver.run());
                let endpoint = handle
                    .create_qp(pd.clone(), QpInitAttr::default())
                    .await
                    .unwrap();
                let other = handle
                    .create_qp(pd.clone(), QpInitAttr::default())
                    .await
                    .unwrap();
                let submitter = endpoint.submitter.upgrade().unwrap();
                let VerbsQp::Raw(qp) = &submitter.qp else {
                    panic!("expected raw QP")
                };
                connect_loopback(qp, &pd);
                let recv = || {
                    let buf = RegisteredBuf::register(&pd, vec![0; 8]).unwrap();
                    submitter.try_post(op::Recv::new(buf)).unwrap()
                };
                let first = recv();
                let second = recv();
                // A signaled empty SEND outside the registry produces an unknown
                // WR ID on this known QP, without exposing any untracked memory.
                qp.post_send(&mut SendWr::new(u64::MAX, WrOpcode::Send).flags(SendFlags::SIGNALED))
                    .unwrap();
                assert_eq!(endpoint.life.closed().await, CloseReason::QpFailure);
                first.await.0.unwrap();
                assert!(matches!(
                    second.await.0,
                    Err(Error::WorkCompletion {
                        status: rdma_io_sys::IBV_WC_WR_FLUSH_ERR,
                        ..
                    })
                ));
                assert!(other.life.closed().now_or_never().is_none());
                let healthy = other.submitter.upgrade().unwrap();
                let VerbsQp::Raw(qp) = &healthy.qp else {
                    panic!("expected raw QP")
                };
                connect_loopback(qp, &pd);
                let dst = RegisteredBuf::register(&pd, vec![0; 8]).unwrap();
                let src = RegisteredBuf::register(&pd, b"live".to_vec()).unwrap();
                let recv = healthy.try_post(op::Recv::new(dst)).unwrap();
                healthy
                    .try_post(op::Send::new(src))
                    .unwrap()
                    .await
                    .0
                    .unwrap();
                let (result, data) = recv.await;
                result.unwrap();
                assert_eq!(data.as_slice(), b"live");
                handle.shutdown();
                progress.await.unwrap().unwrap();
            })
            .await
            .unwrap();
        }
    }

    #[cfg(feature = "tokio")]
    #[test_log::test(tokio::test(flavor = "current_thread"))]
    async fn live_rxe_spawned_driver_rearms_and_flushes_pending_receive() {
        use crate::qp::QpInitAttr;
        use crate::v3::{CompletionMode, RdmaDriver, TokioReactor};
        use std::time::Duration;

        let ctx = require_rdma_device!(rxe);
        let pd = ctx.alloc_pd().unwrap();
        for mode in CompletionMode::TEST_MODES {
            tokio::time::timeout(Duration::from_secs(5), async {
                let (handle, driver) = RdmaDriver::builder()
                    .reactor(TokioReactor)
                    .completion_mode(mode)
                    .build(ctx.clone())
                    .unwrap();
                let progress = tokio::spawn(driver.run());
                let endpoint = handle
                    .create_qp(pd.clone(), QpInitAttr::default())
                    .await
                    .unwrap();
                let submitter = endpoint.submitter.upgrade().unwrap();
                let VerbsQp::Raw(qp) = &submitter.qp else {
                    panic!("expected raw loopback QP");
                };
                connect_loopback(qp, &pd);
                for payload in [b"ping", b"pong"] {
                    let src = RegisteredBuf::register(&pd, payload.to_vec()).unwrap();
                    let dst = RegisteredBuf::register(&pd, vec![0; 16]).unwrap();
                    let recv = submitter.try_post(op::Recv::new(dst)).unwrap();
                    let send = Submitter::post(&endpoint.submitter, op::Send::new(src))
                        .await
                        .unwrap();
                    send.await.0.unwrap();
                    let (result, dst) = recv.await;
                    result.unwrap();
                    assert_eq!(dst.as_slice(), payload);
                }
                let dst = RegisteredBuf::register(&pd, vec![0; 16]).unwrap();
                let recv = submitter.try_post(op::Recv::new(dst)).unwrap();
                drop(submitter);
                handle.shutdown();
                progress.await.unwrap().unwrap();
                assert!(endpoint.submitter.upgrade().is_none());
                assert!(matches!(
                    recv.now_or_never().unwrap().0,
                    Err(Error::WorkCompletion {
                        status: rdma_io_sys::IBV_WC_WR_FLUSH_ERR,
                        ..
                    })
                ));
            })
            .await
            .unwrap_or_else(|_| panic!("{mode:?} progress timed out"));
        }
    }

    #[test_log::test]
    fn receive_flush_stops_admission_before_waking_ticket() {
        use std::task::{Context, Wake, Waker};

        struct Repost {
            target: Arc<Submitter<Recording>>,
            rejected: AtomicBool,
        }

        impl Wake for Repost {
            fn wake(self: Arc<Self>) {
                let slot = RegisteredBuf::register(&self.target.qp.pd, vec![0]).unwrap();
                match self.target.registry.try_register(op::Recv::new(slot)) {
                    Err((Error::ConnectionFault(_), _)) => {
                        self.rejected.store(true, Ordering::Release)
                    }
                    Ok(posting) => drop(posting.unposted().unwrap()),
                    Err((error, _)) => panic!("unexpected repost error: {error}"),
                }
            }
        }

        let pd = require_rdma_device!().alloc_pd().unwrap();
        let slot = RegisteredBuf::register(&pd, vec![0]).unwrap();
        let target = Arc::new(Submitter::new(Recording::new(pd), LIMITS, LIMITS));
        let mut ticket = target.try_post(op::Recv::new(slot)).unwrap();
        let repost = Arc::new(Repost {
            target: target.clone(),
            rejected: AtomicBool::new(false),
        });
        let waker = Waker::from(repost.clone());
        assert!(
            std::pin::Pin::new(&mut ticket)
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        let id = target.qp.requests.lock().unwrap()[0].0;
        let mut wc = completion(id, rdma_io_sys::IBV_WC_RECV, 0);
        wc.inner.status = rdma_io_sys::IBV_WC_WR_FLUSH_ERR;
        target.dispatch(Direction::Recv, wc).unwrap();
        assert!(
            repost.rejected.load(Ordering::Acquire),
            "flush waiter could repost"
        );
        let (_, slot) = ticket.now_or_never().unwrap();
        assert!(matches!(
            Submitter::post(&Arc::downgrade(&target), op::Recv::new(slot)).now_or_never(),
            Some(Err(PostError::Rejected(Error::ConnectionFault(_), _)))
        ));
    }

    #[test_log::test]
    fn posting_uses_exact_registered_views_and_waits_before_calling_verbs() {
        let pd = require_rdma_device!().alloc_pd().unwrap();
        let pool = RegisteredBufPool::new(
            &pd,
            PoolConfig {
                buffer_size: 64,
                buffer_count: 2,
            },
        )
        .unwrap();
        let submitter = Arc::new(Submitter::new(Recording::new(pd.clone()), LIMITS, LIMITS));
        let target = Arc::downgrade(&submitter);
        let mut send = pool.try_acquire().unwrap().slice(4..20);
        send.set_len(5).unwrap();
        let send_addr = send.as_slice().as_ptr() as u64;
        let mut recv = pool.try_acquire().unwrap().slice(9..41);
        recv.set_len(0).unwrap();
        let recv_addr = recv.as_mut_slice().as_ptr() as u64;

        let sent = submitter.try_post(op::Send::new(send)).unwrap();
        let received = Submitter::post(&target, op::Recv::new(recv))
            .now_or_never()
            .unwrap()
            .unwrap();
        let empty = RegisteredBuf::register(&pd, vec![0; 8]).unwrap().slice(..0);
        let Err(PostError::Rejected(Error::WouldBlock, empty)) =
            submitter.try_post(op::Send::new(empty))
        else {
            panic!("busy send queue did not return the input");
        };
        let mut waiting = Box::pin(Submitter::post(&target, empty));
        assert!(waiting.as_mut().now_or_never().is_none());
        let requests = submitter.qp.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let (send_id, send_sge) = requests[0];
        let (recv_id, recv_sge) = requests[1];
        drop(requests);
        let send_sge = send_sge.unwrap();
        let recv_sge = recv_sge.unwrap();
        assert_eq!((send_sge.addr, send_sge.length), (send_addr, 5));
        assert_eq!((recv_sge.addr, recv_sge.length), (recv_addr, 32));
        assert_eq!(send_sge.lkey, recv_sge.lkey);
        submitter
            .dispatch(
                Direction::Send,
                completion(send_id, rdma_io_sys::IBV_WC_SEND, 0),
            )
            .unwrap();
        let empty = waiting.now_or_never().unwrap().unwrap();
        let (id, sge) = submitter.qp.requests.lock().unwrap()[2];
        assert!(sge.is_none());
        submitter
            .dispatch(Direction::Send, completion(id, rdma_io_sys::IBV_WC_SEND, 0))
            .unwrap();
        submitter
            .dispatch(
                Direction::Recv,
                completion(recv_id, rdma_io_sys::IBV_WC_RECV, 7),
            )
            .unwrap();
        sent.now_or_never().unwrap().0.unwrap();
        empty.now_or_never().unwrap().0.unwrap();
        let (result, recv) = received.now_or_never().unwrap();
        result.unwrap();
        assert_eq!(recv.len(), 7);
        drop(recv);
        assert_eq!(pool.available(), 2);
    }

    #[test_log::test]
    fn posting_rejects_wrong_pd_and_only_rolls_back_confirmed_failures() {
        let ctx = require_rdma_device!();
        let pd = ctx.alloc_pd().unwrap();
        let mut submitter = Submitter::new(Recording::new(pd.clone()), LIMITS, LIMITS);
        let wrong = RegisteredBuf::register(&ctx.alloc_pd().unwrap(), vec![1]).unwrap();
        assert!(matches!(
            submitter.try_post(op::Send::new(wrong)),
            Err(PostError::Rejected(Error::InvalidArg(_), _))
        ));
        assert!(submitter.qp.requests.lock().unwrap().is_empty());

        let pool = RegisteredBufPool::new(
            &pd,
            PoolConfig {
                buffer_size: 8,
                buffer_count: 1,
            },
        )
        .unwrap();
        let buf = pool.try_acquire().unwrap().slice(..4);
        let addr = buf.as_slice().as_ptr();
        submitter.qp.reject = Some(true);
        let Err(PostError::Rejected(Error::Verbs(error), op)) =
            submitter.try_post(op::Send::new(buf))
        else {
            panic!("expected confirmed rejection");
        };
        assert_eq!(error.raw_os_error(), Some(libc::ENOMEM));
        let buf = op.into_inner();
        assert_eq!(addr, buf.as_slice().as_ptr());
        submitter.qp.reject = Some(false);
        assert!(matches!(
            submitter.try_post(op::Send::new(buf)),
            Err(PostError::Fault(Error::Verbs(_)))
        ));
        assert_eq!(pool.available(), 0);
        assert!(submitter.registry.only_uncertain());
        assert!(!submitter.registry.drained());
        let id = submitter.qp.requests.lock().unwrap()[1].0;
        submitter
            .dispatch(Direction::Send, completion(id, rdma_io_sys::IBV_WC_SEND, 0))
            .unwrap();
        assert_eq!(pool.available(), 1);
        let recv = op::Recv::new(pool.try_acquire().unwrap());
        assert!(matches!(
            submitter.try_post(recv),
            Err(PostError::Rejected(Error::ConnectionFault(_), _))
        ));
    }
}
