//! One nonblocking verbs event reader per raw context, shared by v3 drivers.

use std::collections::HashMap;
use std::io;
use std::os::fd::BorrowedFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::task::{Context, Poll};

use futures::task::AtomicWaker;
use rdma_io_sys::*;

use super::cm::VerbsQp as QueuePair;
use super::{FdNotifier, Reactor};
use crate::comp_channel::set_nonblocking;
use crate::cq::CompletionQueue;
use crate::device;
use crate::{Error, Result};

const EVENT_BUDGET: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Resource {
    Qp(usize),
    Cq(usize),
}

#[derive(Default)]
struct Hub {
    reader: AtomicBool,
    fatal: AtomicBool,
    removed: AtomicBool,
    drivers: Mutex<Vec<Weak<AtomicWaker>>>,
    resources: Mutex<HashMap<Resource, Arc<Signal>>>,
}

struct Signal {
    failed: AtomicBool,
    driver: Arc<AtomicWaker>,
}

pub(super) struct Watch {
    hub: Arc<Hub>,
    key: Resource,
    signal: Arc<Signal>,
}

impl Watch {
    pub(super) fn failed(&self) -> bool {
        self.signal.failed.load(Ordering::Acquire)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let mut resources = self.hub.resources.lock().unwrap();
        if resources
            .get(&self.key)
            .is_some_and(|s| Arc::ptr_eq(s, &self.signal))
        {
            resources.remove(&self.key);
        }
    }
}

impl Hub {
    fn for_context(ctx: &device::Context) -> Arc<Self> {
        // CM can wrap the same verbs context in several Rust facades.
        static HUBS: LazyLock<Mutex<HashMap<usize, Weak<Hub>>>> = LazyLock::new(Mutex::default);
        let mut hubs = HUBS.lock().unwrap();
        hubs.retain(|_, hub| hub.strong_count() != 0);
        let slot = hubs.entry(ctx.as_raw() as usize).or_default();
        if let Some(hub) = slot.upgrade() {
            return hub;
        }
        let hub = Arc::new(Self::default());
        *slot = Arc::downgrade(&hub);
        hub
    }

    fn wake_drivers(&self) {
        let drivers: Vec<_> = self
            .drivers
            .lock()
            .unwrap()
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        for driver in drivers {
            driver.wake();
        }
    }

    fn fail(&self) {
        if !self.fatal.swap(true, Ordering::AcqRel) {
            self.wake_drivers();
        }
    }

    fn deliver(&self, event: &mut ibv_async_event, ack: impl FnOnce(&mut ibv_async_event)) {
        let kind = event.event_type;
        // SAFETY: only the event type's active union member is read. Capture
        // the registration, not a pointer that could be reused after ack.
        let key = match kind {
            IBV_EVENT_QP_FATAL | IBV_EVENT_QP_REQ_ERR | IBV_EVENT_QP_ACCESS_ERR => {
                Some(Resource::Qp(unsafe { event.element.qp } as usize))
            }
            IBV_EVENT_CQ_ERR => Some(Resource::Cq(unsafe { event.element.cq } as usize)),
            _ => None,
        };
        let target = key.and_then(|key| self.resources.lock().unwrap().get(&key).cloned());
        // Waking a driver may synchronously cause destruction of the object.
        ack(event);
        if kind == IBV_EVENT_DEVICE_FATAL {
            self.removed.store(true, Ordering::Release);
            self.fail();
        } else if let Some(target) = target {
            tracing::error!(kind, "RDMA resource fault");
            target.failed.store(true, Ordering::Release);
            target.driver.wake();
        } else {
            tracing::debug!(kind, "acknowledged RDMA event");
        }
    }

    fn read(&self, ctx: &device::Context) -> Result<()> {
        let mut event = ibv_async_event::default();
        // SAFETY: the elected reader holds the context and uses its nonblocking fd.
        if unsafe { ibv_get_async_event(ctx.as_raw(), &mut event) } != 0 {
            return Err(Error::Verbs(io::Error::last_os_error()));
        }
        // SAFETY: the read succeeded and deliver acknowledges this event once.
        self.deliver(&mut event, |event| unsafe { ibv_ack_async_event(event) });
        Ok(())
    }
}

pub(super) struct DeviceEvents<N> {
    hub: Arc<Hub>,
    wake: Arc<AtomicWaker>,
    notifier: Option<N>,
    owner: bool,
}

impl<N: FdNotifier> DeviceEvents<N> {
    pub(super) fn device_removed(&self) {
        self.hub.removed.store(true, Ordering::Release);
        self.hub.fail();
    }

    pub(super) fn lost_device(&self) -> bool {
        self.hub.removed.load(Ordering::Acquire)
    }

    pub(super) fn new(ctx: &device::Context) -> Self {
        Self::subscribe(Hub::for_context(ctx))
    }

    fn subscribe(hub: Arc<Hub>) -> Self {
        let wake = Arc::new(AtomicWaker::new());
        hub.drivers.lock().unwrap().push(Arc::downgrade(&wake));
        Self {
            hub,
            wake,
            notifier: None,
            owner: false,
        }
    }

    fn watch(&self, key: Resource) -> Watch {
        let signal = Arc::new(Signal {
            failed: AtomicBool::new(false),
            driver: self.wake.clone(),
        });
        self.hub
            .resources
            .lock()
            .unwrap()
            .insert(key, signal.clone());
        Watch {
            hub: self.hub.clone(),
            key,
            signal,
        }
    }

    pub(super) fn watch_qp(&self, qp: &QueuePair) -> Watch {
        self.watch(Resource::Qp(qp.as_raw() as usize))
    }

    pub(super) fn watch_cqs(
        &self,
        (send, recv): (&Arc<CompletionQueue>, &Arc<CompletionQueue>),
    ) -> [Watch; 2] {
        [send, recv].map(|cq| self.watch(Resource::Cq(cq.as_raw() as usize)))
    }

    pub(super) fn poll(
        &mut self,
        cx: &mut Context<'_>,
        ctx: &device::Context,
        reactor: &impl Reactor<Notifier = N>,
    ) -> Result<()> {
        self.wake.register(cx.waker());
        if self.hub.fatal.load(Ordering::Acquire) {
            return Err(Error::ConnectionFault("RDMA device failed"));
        }
        if !self.owner {
            if self
                .hub
                .reader
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return Ok(());
            }
            self.owner = true;
            // SAFETY: ctx owns the async event fd and is alive for registration.
            let raw = unsafe { (*ctx.as_raw()).async_fd };
            set_nonblocking(raw)?;
            // SAFETY: fcntl succeeded on the live context's descriptor.
            let fd = unsafe { BorrowedFd::borrow_raw(raw) };
            self.notifier = Some(reactor.register(fd)?);
        }
        let notifier = self.notifier.as_mut().expect("reader registered");
        self.hub.poll_batch(cx, notifier, || self.hub.read(ctx))
    }
}

impl Hub {
    fn poll_batch(
        &self,
        cx: &mut Context<'_>,
        notifier: &mut impl FdNotifier,
        mut read: impl FnMut() -> Result<()>,
    ) -> Result<()> {
        for _ in 0..EVENT_BUDGET {
            match notifier.poll_read(cx, &mut read) {
                Poll::Pending => return Ok(()),
                Poll::Ready(Err(Error::Verbs(err))) if err.kind() == io::ErrorKind::Interrupted => {
                    continue;
                }
                Poll::Ready(Err(err)) => {
                    self.fail();
                    return Err(err);
                }
                Poll::Ready(Ok(())) if self.fatal.load(Ordering::Acquire) => {
                    return Err(Error::ConnectionFault("RDMA device failed"));
                }
                Poll::Ready(Ok(())) => {}
            }
        }
        cx.waker().wake_by_ref();
        Ok(())
    }
}

impl<N> Drop for DeviceEvents<N> {
    fn drop(&mut self) {
        let wake = Arc::downgrade(&self.wake);
        self.hub
            .drivers
            .lock()
            .unwrap()
            .retain(|d| !d.ptr_eq(&wake));
        if self.owner {
            drop(self.notifier.take());
            self.hub.reader.store(false, Ordering::Release);
            self.hub.wake_drivers();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v3::completion::fd::tests::TestReactor;
    use crate::v3::{CloseReason, CompletionMode, RdmaDriver};
    use futures::FutureExt;
    use std::sync::atomic::AtomicUsize;
    use std::task::{Wake, Waker};

    #[derive(Default)]
    struct Counter(AtomicUsize);

    impl Wake for Counter {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    struct Ready;

    impl FdNotifier for Ready {
        fn poll_read<T>(
            &mut self,
            _: &mut Context<'_>,
            mut read: impl FnMut() -> Result<T>,
        ) -> Poll<Result<T>> {
            Poll::Ready(read())
        }
    }

    #[test]
    fn acknowledges_before_waking_only_the_registered_owner() {
        let hub = Arc::new(Hub::default());
        let first = DeviceEvents::<Ready>::subscribe(hub.clone());
        let second = DeviceEvents::<Ready>::subscribe(hub.clone());
        let a = Arc::new(Counter::default());
        let b = Arc::new(Counter::default());
        first.wake.register(&Waker::from(a.clone()));
        second.wake.register(&Waker::from(b.clone()));
        let qp = first.watch(Resource::Qp(1));
        let cq = second.watch(Resource::Cq(1));
        let other = first.watch(Resource::Qp(2));
        let mut acks = 0;
        let mut event = ibv_async_event {
            event_type: IBV_EVENT_QP_FATAL,
            ..Default::default()
        };
        event.element.qp = std::ptr::without_provenance_mut(1);
        hub.deliver(&mut event, |_| {
            assert_eq!(a.0.load(Ordering::Relaxed), 0);
            acks += 1;
        });
        assert!(qp.failed());
        assert!(!cq.failed());
        assert_eq!(a.0.load(Ordering::Relaxed), 1);
        assert_eq!(b.0.load(Ordering::Relaxed), 0);
        event.event_type = IBV_EVENT_CQ_ERR;
        event.element.cq = std::ptr::without_provenance_mut(1);
        hub.deliver(&mut event, |_| acks += 1);
        assert!(cq.failed());
        assert!(!other.failed());
        assert_eq!(b.0.load(Ordering::Relaxed), 1);
        assert_eq!(acks, 2);
    }

    #[test]
    fn event_does_not_follow_a_reused_address_after_ack() {
        let hub = Arc::new(Hub::default());
        let driver = DeviceEvents::<Ready>::subscribe(hub.clone());
        let old = driver.watch(Resource::Qp(42));
        let mut new = None;
        let mut event = ibv_async_event {
            event_type: IBV_EVENT_QP_ACCESS_ERR,
            ..Default::default()
        };
        event.element.qp = std::ptr::without_provenance_mut(42);
        hub.deliver(&mut event, |_| {
            drop(old);
            new = Some(driver.watch(Resource::Qp(42)));
        });
        assert!(!new.unwrap().failed());
    }

    #[test]
    fn informational_events_are_acked_and_yield_at_the_budget() {
        let hub = Hub::default();
        let counter = Arc::new(Counter::default());
        let waker = Waker::from(counter.clone());
        let mut cx = Context::from_waker(&waker);
        let mut acks = 0;
        hub.poll_batch(&mut cx, &mut Ready, || {
            let mut event = ibv_async_event {
                event_type: IBV_EVENT_PORT_ACTIVE,
                ..Default::default()
            };
            hub.deliver(&mut event, |_| acks += 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(acks, EVENT_BUDGET);
        assert_eq!(counter.0.load(Ordering::Relaxed), 1);
    }

    #[test_log::test]
    fn one_reader_hands_off_to_an_already_parked_driver() {
        let ctx = require_rdma_device!();
        let mut first = DeviceEvents::new(&ctx);
        let mut second = DeviceEvents::new(&ctx);
        let counter = Arc::new(Counter::default());
        let waker = Waker::from(counter.clone());
        let mut cx = Context::from_waker(&waker);
        first.poll(&mut cx, &ctx, &TestReactor).unwrap();
        second.poll(&mut cx, &ctx, &TestReactor).unwrap();
        assert!(first.notifier.is_some());
        assert!(second.notifier.is_none());
        drop(first);
        assert_eq!(counter.0.load(Ordering::Relaxed), 1);
        second.poll(&mut cx, &ctx, &TestReactor).unwrap();
        assert!(second.notifier.is_some());
    }

    #[test_log::test]
    fn shared_cq_fault_does_not_stop_an_independent_driver() {
        let ctx = require_rdma_device!();
        let hub = Hub::for_context(&ctx);
        let (other_handle, other) = RdmaDriver::builder()
            .reactor(TestReactor)
            .build(ctx.clone())
            .unwrap();
        let mut other = Box::pin(other.run());
        assert!(other.as_mut().now_or_never().is_none());
        for mode in [CompletionMode::SHARED_FD, CompletionMode::BusyPoll] {
            let (_handle, shared) = RdmaDriver::builder()
                .reactor(TestReactor)
                .completion_mode(mode)
                .build(ctx.clone())
                .unwrap();
            let mut shared = Box::pin(shared.run());
            assert!(shared.as_mut().now_or_never().is_none());
            let Resource::Cq(cq) = *hub.resources.lock().unwrap().keys().next().unwrap() else {
                panic!("expected the shared CQ pair");
            };
            let mut event = ibv_async_event {
                event_type: IBV_EVENT_CQ_ERR,
                ..Default::default()
            };
            event.element.cq = std::ptr::without_provenance_mut(cq);
            hub.deliver(&mut event, |_| {});
            assert!(matches!(
                shared.now_or_never(),
                Some(Err(Error::ConnectionFault(
                    "shared completion queue failed"
                )))
            ));
            assert!(other.as_mut().now_or_never().is_none());
        }
        other_handle.shutdown();
        assert!(matches!(other.now_or_never(), Some(Ok(()))));
    }

    #[test_log::test]
    fn dedicated_faults_retire_only_the_matching_routes() {
        use crate::qp::QpInitAttr;

        let ctx = require_rdma_device!(rxe);
        let pd = ctx.alloc_pd().unwrap();
        let hub = Hub::for_context(&ctx);
        let (handle, driver) = RdmaDriver::builder()
            .reactor(TestReactor)
            .build(ctx)
            .unwrap();
        let mut run = Box::pin(driver.run());
        let mut endpoints = Vec::new();
        for _ in 0..3 {
            let mut setup = Box::pin(handle.create_qp(pd.clone(), QpInitAttr::default()));
            assert!(setup.as_mut().now_or_never().is_none());
            assert!(run.as_mut().now_or_never().is_none());
            endpoints.push(setup.now_or_never().unwrap().unwrap());
        }
        let mut qp_event = ibv_async_event {
            event_type: IBV_EVENT_QP_FATAL,
            ..Default::default()
        };
        qp_event.element.qp = endpoints[0].submitter.upgrade().unwrap().qp.as_raw();
        hub.deliver(&mut qp_event, |_| {});
        assert!(run.as_mut().now_or_never().is_none());
        assert!(endpoints[0].submitter.upgrade().is_none());
        assert_eq!(
            endpoints[0].life.closed().now_or_never(),
            Some(CloseReason::QpFailure)
        );
        assert!(endpoints[1].submitter.upgrade().is_some());

        let mut cq_event = ibv_async_event {
            event_type: IBV_EVENT_CQ_ERR,
            ..Default::default()
        };
        cq_event.element.cq = endpoints[1]
            .submitter
            .upgrade()
            .unwrap()
            .qp
            .cqs()
            .1
            .as_raw();
        hub.deliver(&mut cq_event, |_| {});
        assert!(run.as_mut().now_or_never().is_none());
        assert!(endpoints[1].submitter.upgrade().is_none());
        assert_eq!(
            endpoints[1].life.closed().now_or_never(),
            Some(CloseReason::CqFailure)
        );
        assert_eq!(endpoints[2].life.closed().now_or_never(), None);
        assert!(endpoints[2].submitter.upgrade().is_some());
        handle.shutdown();
        assert!(matches!(run.now_or_never(), Some(Ok(()))));
    }

    #[test_log::test]
    fn device_fatal_wakes_all_modes_without_cq_or_control_work() {
        let ctx = require_rdma_device!();
        let hub = Hub::for_context(&ctx);
        let mut running = Vec::new();
        for mode in CompletionMode::TEST_MODES {
            let (handle, driver) = RdmaDriver::builder()
                .reactor(TestReactor)
                .completion_mode(mode)
                .build(ctx.clone())
                .unwrap();
            let mut run = Box::pin(driver.run());
            let counter = Arc::new(Counter::default());
            let waker = Waker::from(counter.clone());
            assert!(
                run.as_mut()
                    .poll(&mut Context::from_waker(&waker))
                    .is_pending()
            );
            counter.0.store(0, Ordering::Relaxed);
            running.push((handle, run, counter, waker));
        }
        let mut event = ibv_async_event {
            event_type: IBV_EVENT_DEVICE_FATAL,
            ..Default::default()
        };
        let mut acks = 0;
        hub.deliver(&mut event, |_| acks += 1);
        assert_eq!(acks, 1);
        for (_handle, mut run, counter, waker) in running {
            assert!(counter.0.load(Ordering::Relaxed) > 0);
            assert!(matches!(
                run.as_mut().poll(&mut Context::from_waker(&waker)),
                Poll::Ready(Err(Error::ConnectionFault("RDMA device failed")))
            ));
        }
    }
}
