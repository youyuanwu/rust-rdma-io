//! One driver-owned CQ pair, dedicated to one QP or shared by many.

use std::collections::HashMap;
use std::sync::Arc;

use super::cm::VerbsQp as QueuePair;
use super::op::private::Direction;
use super::post::Submitter;
use super::provider;
use super::registry::Limits;
use crate::cq::CompletionQueue;
use crate::wc::WorkCompletion;
use crate::{Error, Result};

pub(super) mod fd;

const BATCH: usize = 64;

pub(super) trait PollCq {
    fn poll(&mut self, batch: &mut [WorkCompletion]) -> Result<usize>;
    fn arm(&mut self) -> Result<()>;
}

impl PollCq for Arc<CompletionQueue> {
    fn poll(&mut self, batch: &mut [WorkCompletion]) -> Result<usize> {
        self.as_ref().poll(batch)
    }

    fn arm(&mut self) -> Result<()> {
        self.req_notify(false)
    }
}

struct Source<C> {
    cq: C,
    available: usize,
    failed: bool,
    // A one-shot request stays outstanding until we consume this CQ's event,
    // even if a poll already reaped the corresponding completion.
    armed: bool,
}

impl<C> Source<C> {
    fn new(cq: C, capacity: usize) -> Self {
        Self {
            cq,
            available: capacity,
            failed: false,
            armed: false,
        }
    }
}

impl<C: PollCq> Source<C> {
    fn arm_if_needed(&mut self) -> Result<()> {
        if !self.armed {
            self.cq.arm()?;
            self.armed = true;
        }
        Ok(())
    }
}

pub(super) struct CompletionDriver<C = Arc<CompletionQueue>, Q = QueuePair> {
    routes: HashMap<u32, Arc<Submitter<Q>>>,
    send: Source<C>,
    recv: Source<C>,
    batch: [WorkCompletion; BATCH],
    stopped: bool,
}

impl CompletionDriver {
    pub(super) fn new(send: Arc<CompletionQueue>, recv: Arc<CompletionQueue>) -> Result<Self> {
        if Arc::ptr_eq(&send, &recv) {
            return Err(Error::InvalidArg(
                "SEND and RECV require distinct CQs".into(),
            ));
        }
        fn source(cq: Arc<CompletionQueue>) -> Result<Source<Arc<CompletionQueue>>> {
            // SAFETY: the Arc keeps the CQ alive; v3 never resizes a CQ.
            let reported = unsafe { (*cq.as_raw()).cqe };
            let capacity =
                provider::for_context(&cq.ctx).cq_capacity(reported, cq.requested_cqe)?;
            Ok(Source::new(cq, capacity))
        }
        Ok(Self::from_sources(source(send)?, source(recv)?))
    }

    pub(super) fn cqs(&self) -> (&Arc<CompletionQueue>, &Arc<CompletionQueue>) {
        (&self.send.cq, &self.recv.cq)
    }

    /// Attach before exposing the submitter to application tasks.
    pub(super) fn attach(
        &mut self,
        qp: QueuePair,
        send: Limits,
        recv: Limits,
    ) -> Result<Arc<Submitter<QueuePair>>> {
        let (sq, rq) = qp.cqs();
        if !Arc::ptr_eq(sq, &self.send.cq) || !Arc::ptr_eq(rq, &self.recv.cq) {
            return Err(Error::InvalidArg("QP uses a different CQ pair".into()));
        }
        self.insert(Submitter::new(qp, send, recv))
    }
}

impl<C, Q> CompletionDriver<C, Q> {
    fn from_sources(send: Source<C>, recv: Source<C>) -> Self {
        Self {
            routes: HashMap::new(),
            send,
            recv,
            batch: [WorkCompletion::default(); BATCH],
            stopped: false,
        }
    }

    fn insert(&mut self, submitter: Submitter<Q>) -> Result<Arc<Submitter<Q>>> {
        if self.stopped {
            return Err(Error::ConnectionFault("completion driver stopped"));
        }
        let registry = &submitter.registry;
        let qp_num = registry.qp_num();
        if self.routes.contains_key(&qp_num) {
            return Err(Error::ConnectionFault("duplicate QP route"));
        }
        let send = registry.depth(Direction::Send);
        let recv = registry.depth(Direction::Recv);
        if send > self.send.available || recv > self.recv.available {
            return Err(Error::WouldBlock);
        }
        self.send.available -= send;
        self.recv.available -= recv;
        let submitter = Arc::new(submitter);
        self.routes.insert(qp_num, submitter.clone());
        Ok(submitter)
    }

    /// Stop admission now, but keep the route and both CQ reservations until
    /// every post and terminal completion has been accounted for.
    pub(super) fn retire(&mut self, qp_num: u32) -> Result<()> {
        let qp = self
            .routes
            .get(&qp_num)
            .ok_or(Error::ConnectionFault("unknown QP route"))?;
        qp.stop();
        if !qp.registry.drained() {
            return Err(Error::WouldBlock);
        }
        self.send.available += qp.registry.depth(Direction::Send);
        self.recv.available += qp.registry.depth(Direction::Recv);
        self.routes.remove(&qp_num);
        Ok(())
    }

    fn stop(&mut self) {
        if !self.stopped {
            self.stopped = true;
            for qp in self.routes.values() {
                qp.stop();
            }
        }
    }

    /// CM requires QP and ID destruction on device removal. Release the QP
    /// owners instead of leaking whole submitters in Drop. The operation tables
    /// still quarantine every unresolved DMA buffer independently.
    pub(super) fn device_removed(&mut self) {
        self.stop();
        self.routes.clear();
    }
}

impl<C: PollCq, Q> CompletionDriver<C, Q> {
    #[cfg(test)]
    pub(super) fn sweep(&mut self) -> Result<usize> {
        self.sweep_with(|_, error| Err(error))
    }

    /// FD mode only. Avoid arming while busy, but never park on the first
    /// empty sweep: a completion can arrive before its CQ is armed.
    fn sweep_or_arm(&mut self, mut fail_qp: impl FnMut(u32, Error) -> Result<()>) -> Result<usize> {
        let count = self.sweep_with(&mut fail_qp)?;
        if count != 0 {
            return Ok(count);
        }
        if let Err(error) = self
            .send
            .arm_if_needed()
            .and_then(|()| self.recv.arm_if_needed())
        {
            self.stop();
            return Err(error);
        }
        self.sweep_with(fail_qp)
    }

    /// Poll each direction once. Even after a fault, account for all CQEs
    /// already removed from hardware and make progress on the other CQ.
    pub(super) fn sweep_with(
        &mut self,
        mut fail_qp: impl FnMut(u32, Error) -> Result<()>,
    ) -> Result<usize> {
        let mut total = 0;
        let mut fault = None;
        for direction in [Direction::Recv, Direction::Send] {
            let source = match direction {
                Direction::Recv => &mut self.recv,
                Direction::Send => &mut self.send,
            };
            if source.failed {
                continue;
            }
            let n = match source.cq.poll(&mut self.batch) {
                Ok(n) => n,
                Err(error) => {
                    source.failed = true;
                    tracing::error!(?direction, %error, "CQ poll failed");
                    self.stop();
                    fault.get_or_insert(error);
                    continue;
                }
            };
            total += n;
            for i in 0..n {
                let wc = self.batch[i];
                // Providers may omit send counts. A READ must not inherit a
                // receive length when the two CQs reuse this batch.
                self.batch[i].inner.byte_len = 0;
                let qp_num = wc.qp_num();
                let error = match self.routes.get(&qp_num) {
                    Some(qp) => match qp.dispatch(direction, wc) {
                        Ok(()) => continue,
                        Err(error) => {
                            qp.stop();
                            error
                        }
                    },
                    None => {
                        self.stop();
                        Error::ConnectionFault("completion for unknown QP")
                    }
                };
                tracing::error!(qp_num, ?direction, wr_id = wc.wr_id(), %error, "CQ routing fault");
                if !self.stopped {
                    if let Err(error) = fail_qp(qp_num, error) {
                        fault.get_or_insert(error);
                    }
                    continue;
                }
                fault.get_or_insert(error);
            }
        }
        match fault {
            Some(error) => Err(error),
            None if self.stopped => Err(Error::ConnectionFault("completion driver stopped")),
            None => Ok(total),
        }
    }
}

impl<C, Q> Drop for CompletionDriver<C, Q> {
    fn drop(&mut self) {
        self.stop();
        for (qp_num, qp) in self.routes.drain() {
            let unresolved = qp.registry.unresolved();
            if unresolved != 0 {
                // A posting call or DMA may still be active. The QP retains
                // its PD and both CQs; the registry retains the buffers.
                std::mem::forget(qp);
                tracing::error!(
                    qp_num,
                    unresolved,
                    "quarantined QP with unresolved work on driver drop"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use futures::FutureExt;

    use super::*;
    use crate::v3::Submitted;
    use crate::v3::op::tests::Probe;
    use crate::v3::registry::Registry;

    #[derive(Default)]
    struct TestCq {
        entries: VecDeque<WorkCompletion>,
        polls: usize,
        arms: usize,
        fail: bool,
        on_arm: Option<WorkCompletion>,
    }

    impl PollCq for TestCq {
        fn arm(&mut self) -> Result<()> {
            self.arms += 1;
            if let Some(wc) = self.on_arm.take() {
                self.entries.push_back(wc);
            }
            Ok(())
        }

        fn poll(&mut self, batch: &mut [WorkCompletion]) -> Result<usize> {
            self.polls += 1;
            if self.fail {
                return Err(Error::Verbs(std::io::Error::from_raw_os_error(libc::EIO)));
            }
            let n = self.entries.len().min(batch.len());
            for wc in &mut batch[..n] {
                *wc = self.entries.pop_front().unwrap();
            }
            Ok(n)
        }
    }

    fn driver(capacity: usize) -> CompletionDriver<TestCq, ()> {
        let source = || Source::new(TestCq::default(), capacity);
        CompletionDriver::from_sources(source(), source())
    }

    fn qp(number: u32, depth: u32) -> Submitter<()> {
        let limits = Limits {
            depth,
            operations: depth as usize,
        };
        Submitter {
            qp: (),
            registry: Registry::new(number, limits, limits),
            flushed: Default::default(),
            atomic_responder: Default::default(),
        }
    }

    fn completion(qp_num: u32, wr_id: u64, bytes: u32) -> WorkCompletion {
        let mut wc = WorkCompletion::default();
        wc.inner.qp_num = qp_num;
        wc.inner.wr_id = wr_id;
        wc.inner.byte_len = bytes;
        wc
    }

    fn post(qp: &Submitter<()>, bytes: u32) -> (Submitted<Probe>, WorkCompletion) {
        let posting = qp.registry.try_register(Probe(Arc::new(()))).unwrap();
        let wc = completion(qp.registry.qp_num(), posting.wr_id(), bytes);
        (posting.posted().unwrap(), wc)
    }

    #[test]
    fn unset_provider_depth_only_reserves_the_requested_capacity() {
        use super::provider::{DefaultProvider, Provider};

        let mut queues = driver(DefaultProvider.cq_capacity(0, 4).unwrap());
        queues.insert(qp(1, 4)).unwrap();
        assert!(queues.insert(qp(2, 1)).is_err());
        assert_eq!(DefaultProvider.cq_capacity(8, 4).unwrap(), 8);
        assert!(DefaultProvider.cq_capacity(-1, 4).is_err());
        assert!(DefaultProvider.cq_capacity(0, 0).is_err());
    }

    #[test_log::test]
    fn poll_empty_device_queues() {
        let ctx = require_rdma_device!();
        let send = ctx.create_cq(16).unwrap();
        assert!(matches!(
            CompletionDriver::new(send.clone(), send.clone()),
            Err(Error::InvalidArg(_))
        ));
        let recv = ctx.create_cq(16).unwrap();
        let mut driver = CompletionDriver::new(send, recv).unwrap();
        assert_eq!(driver.sweep().unwrap(), 0);
    }

    #[test]
    fn mixed_batch_routes_identical_ids_and_continues_past_stale_entries() {
        let mut driver = driver(4);
        let a = driver.insert(qp(1, 2)).unwrap();
        let b = driver.insert(qp(2, 2)).unwrap();
        let (first, wc1) = post(&a, 10);
        let (second, wc2) = post(&b, 20);
        assert_eq!(wc1.wr_id(), wc2.wr_id());
        let (failed, mut flush) = post(&a, 30);
        flush.inner.status = rdma_io_sys::IBV_WC_WR_FLUSH_ERR;
        flush.inner.vendor_err = 77;
        driver.send.cq.entries.extend([wc1, wc1, wc2, flush]);
        let mut faults = Vec::new();
        let count = driver
            .sweep_with(|number, error| {
                assert!(matches!(error, Error::ConnectionFault(_)));
                faults.push(number);
                Ok(())
            })
            .unwrap();
        assert_eq!(count, 4);
        assert_eq!(faults, [1]);
        assert_eq!(first.now_or_never().unwrap().0.unwrap(), 10);
        assert_eq!(second.now_or_never().unwrap().0.unwrap(), 20);
        assert!(matches!(
            failed.now_or_never().unwrap().0,
            Err(Error::WorkCompletion {
                status: rdma_io_sys::IBV_WC_WR_FLUSH_ERR,
                vendor_err: 77
            })
        ));
        assert!(a.registry.try_register(Probe(Arc::new(()))).is_err());
        let (next, wc) = post(&b, 40);
        driver.send.cq.entries.push_back(wc);
        assert_eq!(driver.sweep().unwrap(), 1);
        assert_eq!(next.now_or_never().unwrap().0.unwrap(), 40);
    }

    #[test]
    fn unknown_qp_stops_admission_without_discarding_the_batch_tail() {
        let mut driver = driver(1);
        let route = driver.insert(qp(1, 1)).unwrap();
        let (ticket, wc) = post(&route, 42);
        driver
            .send
            .cq
            .entries
            .extend([completion(2, wc.wr_id(), 0), wc]);
        assert!(matches!(driver.sweep(), Err(Error::ConnectionFault(_))));
        assert_eq!(ticket.now_or_never().unwrap().0.unwrap(), 42);
        assert!(matches!(
            route.registry.try_register(Probe(Arc::new(()))),
            Err((Error::ConnectionFault(_), _))
        ));
        driver.retire(1).unwrap();
        assert!(matches!(
            driver.insert(qp(2, 1)),
            Err(Error::ConnectionFault(_))
        ));
    }

    #[test]
    fn fd_drains_ready_work_before_arming_and_rechecks_before_parking() {
        let mut driver = driver(2);
        let qp = driver.insert(qp(1, 2)).unwrap();
        let (ready, first) = post(&qp, 1);
        let (racing, second) = post(&qp, 2);
        driver.send.cq.entries.push_back(first);
        driver.send.cq.on_arm = Some(second);

        assert_eq!(driver.sweep_or_arm(|_, e| Err(e)).unwrap(), 1);
        assert_eq!(ready.now_or_never().unwrap().0.unwrap(), 1);
        assert!(driver.send.cq.on_arm.is_some());

        assert_eq!(driver.sweep_or_arm(|_, e| Err(e)).unwrap(), 1);
        assert_eq!(racing.now_or_never().unwrap().0.unwrap(), 2);
        assert_eq!(driver.sweep_or_arm(|_, e| Err(e)).unwrap(), 0);
        // The racing completion was reaped, but its notification is still pending.
        assert_eq!((driver.send.cq.arms, driver.recv.cq.arms), (1, 1));
        driver.retire(1).unwrap();
    }

    #[test]
    fn bounds_each_sweep_and_reaps_detached_operations() {
        let mut driver = driver(BATCH + 1);
        let qp = driver.insert(qp(1, (BATCH + 1) as u32)).unwrap();
        for _ in 0..=BATCH {
            let (ticket, wc) = post(&qp, 1);
            drop(ticket);
            driver.send.cq.entries.push_back(wc);
        }
        assert_eq!(driver.sweep().unwrap(), BATCH);
        assert_eq!(driver.recv.cq.polls, 1);
        assert_eq!(driver.send.cq.polls, 1);
        assert!(matches!(driver.retire(1), Err(Error::WouldBlock)));
        assert_eq!(driver.sweep().unwrap(), 1);
        driver.retire(1).unwrap();
        assert_eq!(driver.sweep().unwrap(), 0);
    }

    #[test]
    fn early_completion_keeps_route_and_reservations_until_post_returns() {
        let mut driver = driver(1);
        let route = driver.insert(qp(1, 1)).unwrap();
        let posting = route.registry.try_register(Probe(Arc::new(()))).unwrap();
        driver
            .send
            .cq
            .entries
            .push_back(completion(1, posting.wr_id(), 8));
        driver.sweep().unwrap();
        assert!(matches!(driver.retire(1), Err(Error::WouldBlock)));
        assert!(matches!(
            driver.insert(qp(1, 1)),
            Err(Error::ConnectionFault(_))
        ));
        assert!(matches!(driver.insert(qp(2, 1)), Err(Error::WouldBlock)));
        let ticket = posting.posted().unwrap();
        driver.retire(1).unwrap();
        driver.insert(qp(2, 1)).unwrap();
        assert_eq!(ticket.now_or_never().unwrap().0.unwrap(), 8);
    }

    #[test]
    fn failed_receive_cq_stops_shared_admission_but_send_still_drains() {
        let mut driver = driver(2);
        let a = driver.insert(qp(1, 1)).unwrap();
        let b = driver.insert(qp(2, 1)).unwrap();
        let (ticket, wc) = post(&a, 11);
        let (later, later_wc) = post(&b, 22);
        let mut waiter = Box::pin(b.registry.register(Probe(Arc::new(()))));
        assert!(waiter.as_mut().now_or_never().is_none());
        driver.recv.cq.fail = true;
        driver.send.cq.entries.push_back(wc);
        assert!(matches!(driver.sweep(), Err(Error::Verbs(_))));
        assert_eq!(ticket.now_or_never().unwrap().0.unwrap(), 11);
        assert!(matches!(
            waiter.now_or_never(),
            Some(Err((Error::ConnectionFault(_), _)))
        ));
        assert!(a.registry.try_register(Probe(Arc::new(()))).is_err());
        driver.send.cq.entries.push_back(later_wc);
        assert!(driver.sweep().is_err());
        assert_eq!(driver.recv.cq.polls, 1);
        assert_eq!(later.now_or_never().unwrap().0.unwrap(), 22);
        assert!(driver.insert(qp(3, 1)).is_err());
    }
}
