//! One nonblocking verbs event reader per raw context, shared by v3 drivers.

use std::collections::HashMap;
use std::io;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::task::{Context, Poll};

use super::cm::VerbsQp as QueuePair;
use super::{FdNotifier, Reactor};
use crate::comp_channel::set_nonblocking;
use crate::cq::{CompletionQueue, CqId};
use crate::device::{self, AsyncEvent};
use crate::qp::QpId;
use crate::{Error, Result};
use futures::task::AtomicWaker;

const EVENT_BUDGET: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Resource {
    Qp(QpId),
    Cq(CqId),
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

    fn deliver(&self, event: AsyncEvent, ack: impl FnOnce()) {
        let kind = event.event_type();
        // Capture the registration before acknowledgement permits ID reuse.
        let key = match event {
            AsyncEvent::QpFatal(id)
            | AsyncEvent::QpRequestError(id)
            | AsyncEvent::QpAccessError(id) => Some(Resource::Qp(id)),
            AsyncEvent::CqError(id) => Some(Resource::Cq(id)),
            _ => None,
        };
        let target = key.and_then(|key| self.resources.lock().unwrap().get(&key).cloned());
        // Waking a driver may synchronously cause destruction of the object.
        ack();
        if event == AsyncEvent::DeviceFatal {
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
        let guard = ctx.get_async_event()?;
        self.deliver(guard.event(), || guard.ack());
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
        self.watch(Resource::Qp(qp.id()))
    }

    pub(super) fn watch_cqs(
        &self,
        (send, recv): (&Arc<CompletionQueue>, &Arc<CompletionQueue>),
    ) -> [Watch; 2] {
        [send, recv].map(|cq| self.watch(Resource::Cq(cq.id())))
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
            let fd = ctx.async_fd()?;
            set_nonblocking(fd.as_raw_fd())?;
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
        let qp = first.watch(Resource::Qp(QpId(1)));
        let cq = second.watch(Resource::Cq(CqId(1)));
        let other = first.watch(Resource::Qp(QpId(2)));
        let mut acks = 0;
        hub.deliver(AsyncEvent::QpFatal(QpId(1)), || {
            assert_eq!(a.0.load(Ordering::Relaxed), 0);
            acks += 1;
        });
        assert!(qp.failed());
        assert!(!cq.failed());
        assert_eq!(a.0.load(Ordering::Relaxed), 1);
        assert_eq!(b.0.load(Ordering::Relaxed), 0);
        hub.deliver(AsyncEvent::CqError(CqId(1)), || acks += 1);
        assert!(cq.failed());
        assert!(!other.failed());
        assert_eq!(b.0.load(Ordering::Relaxed), 1);
        assert_eq!(acks, 2);
    }

    #[test]
    fn event_does_not_follow_a_reused_address_after_ack() {
        let hub = Arc::new(Hub::default());
        let driver = DeviceEvents::<Ready>::subscribe(hub.clone());
        let old = driver.watch(Resource::Qp(QpId(42)));
        let mut new = None;
        hub.deliver(AsyncEvent::QpAccessError(QpId(42)), || {
            drop(old);
            new = Some(driver.watch(Resource::Qp(QpId(42))));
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
            hub.deliver(
                AsyncEvent::Other(rdma_io_sys::IBV_EVENT_PORT_ACTIVE),
                || acks += 1,
            );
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
            hub.deliver(AsyncEvent::CqError(cq), || {});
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
        let qp = endpoints[0].submitter.upgrade().unwrap().qp.id();
        hub.deliver(AsyncEvent::QpFatal(qp), || {});
        assert!(run.as_mut().now_or_never().is_none());
        assert!(endpoints[0].submitter.upgrade().is_none());
        assert_eq!(
            endpoints[0].life.closed().now_or_never(),
            Some(CloseReason::QpFailure)
        );
        assert!(endpoints[1].submitter.upgrade().is_some());

        let cq = endpoints[1].submitter.upgrade().unwrap().qp.cqs().1.id();
        hub.deliver(AsyncEvent::CqError(cq), || {});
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
        let mut acks = 0;
        hub.deliver(AsyncEvent::DeviceFatal, || acks += 1);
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
