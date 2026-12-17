//! Explicitly driven completion progress. Only lifecycle requests cross the
//! control channel; work requests go directly from application tasks to verbs.

use std::collections::HashMap;
use std::future::poll_fn;
use std::pin::Pin;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Weak};
use std::task::{Context, Poll};

use futures::StreamExt;
use futures::channel::{mpsc, oneshot};

use super::Reactor;
use super::completion::{CompletionDriver, fd::FdCompletion};
use super::events::{DeviceEvents, Watch};
use super::op::private::Direction;
use super::post::Submitter;
use super::registry::Limits;
use crate::device;
use crate::pd::ProtectionDomain;
use crate::qp::{QpInitAttr, QueuePair};
use crate::wr::QpType;
use crate::{Error, Result};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CompletionMode {
    /// Dedicated queues per QP. Park on completion notifications when idle.
    #[default]
    Fd,
    /// Shared queues. Poll one bounded batch per direction and yield.
    BusyPoll,
}

/// The application must spawn or otherwise drive [`Self::run`] independently
/// of operation futures. Construction starts no tasks or threads.
#[must_use = "the application must drive RdmaDriver::run"]
pub struct RdmaDriver {
    progress: Pin<Box<dyn Future<Output = Result<()>> + Send>>,
}

impl RdmaDriver {
    pub fn builder() -> DriverBuilder<()> {
        DriverBuilder {
            reactor: (),
            mode: CompletionMode::default(),
        }
    }

    /// Run until shutdown and drain, or report a driver failure.
    pub async fn run(self) -> Result<()> {
        self.progress.await
    }
}

/// Select a reactor and completion mode before building the progress task.
pub struct DriverBuilder<R> {
    reactor: R,
    mode: CompletionMode,
}

impl<R> DriverBuilder<R> {
    pub fn reactor<T: Reactor>(self, reactor: T) -> DriverBuilder<T> {
        DriverBuilder {
            reactor,
            mode: self.mode,
        }
    }

    pub fn completion_mode(mut self, mode: CompletionMode) -> Self {
        self.mode = mode;
        self
    }
}

impl<R: Reactor + 'static> DriverBuilder<R> {
    /// Build an unspawned driver. Once running, v3 owns consumption of this
    /// context's asynchronous device events and sets its async fd nonblocking.
    /// Drivers sharing a context coordinate automatically. Do not concurrently
    /// retrieve events from that context outside v3.
    pub fn build(self, ctx: Arc<device::Context>) -> Result<(DriverHandle, RdmaDriver)> {
        let events = DeviceEvents::new(&ctx);
        let shared = match self.mode {
            CompletionMode::Fd => None,
            CompletionMode::BusyPoll => {
                let depth = ctx.query_device()?.max_cqe.min(1024);
                Some(Box::new(CompletionDriver::new(
                    ctx.create_cq(depth)?,
                    ctx.create_cq(depth)?,
                )?))
            }
        };
        let (tx, rx) = mpsc::unbounded();
        let shutdown = Arc::new(AtomicU8::new(RUNNING));
        let handle = DriverHandle {
            tx,
            shutdown: shutdown.clone(),
        };
        let mut state = Progress {
            shared_faults: shared.as_ref().map(|pair| events.watch_cqs(pair.cqs())),
            events,
            ctx,
            reactor: self.reactor,
            shared,
            routes: HashMap::new(),
            quarantined: false,
            rx,
            shutdown,
        };
        let progress = Box::pin(poll_fn(move |cx| state.poll(cx)));
        Ok((handle, RdmaDriver { progress }))
    }
}

const RUNNING: u8 = 0;
const GRACEFUL: u8 = 1;
const ABORT: u8 = 2;

enum Control {
    Create {
        pd: Arc<ProtectionDomain>,
        attr: QpInitAttr,
        owner: mpsc::UnboundedSender<Control>,
        reply: oneshot::Sender<Result<Endpoint>>,
    },
    Release(Weak<Submitter<QueuePair>>),
    Wake,
}

/// Cloneable control handle. Requests are idempotent; abort overrides shutdown.
#[derive(Clone)]
pub struct DriverHandle {
    tx: mpsc::UnboundedSender<Control>,
    shutdown: Arc<AtomicU8>,
}

impl DriverHandle {
    /// Request graceful shutdown. Await the progress task for completion.
    pub fn shutdown(&self) {
        self.request(GRACEFUL);
    }

    /// Request forced teardown without cancelling the progress task.
    pub fn abort(&self) {
        self.request(ABORT);
    }

    fn request(&self, level: u8) {
        if self.shutdown.fetch_max(level, Ordering::AcqRel) < level {
            // A disconnected receiver means the progress task already exited.
            let _ = self.tx.unbounded_send(Control::Wake);
        }
    }

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "internal setup for the forthcoming connection API"
        )
    )]
    pub(super) async fn create_qp(
        &self,
        pd: Arc<ProtectionDomain>,
        attr: QpInitAttr,
    ) -> Result<Endpoint> {
        if self.shutdown.load(Ordering::Acquire) != RUNNING {
            return Err(Error::ConnectionFault("driver shutting down"));
        }
        let (reply, rx) = oneshot::channel();
        self.tx
            .unbounded_send(Control::Create {
                pd,
                attr,
                owner: self.tx.clone(),
                reply,
            })
            .map_err(|_| Error::ConnectionFault("driver exited"))?;
        rx.await
            .map_err(|_| Error::ConnectionFault("driver exited"))?
    }
}

/// The application-side owner, distinct from the driver's route and tickets.
pub(super) struct Endpoint {
    pub(super) submitter: Weak<Submitter<QueuePair>>,
    owner: mpsc::UnboundedSender<Control>,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        if let Some(submitter) = self.submitter.upgrade() {
            submitter.stop();
            let _ = self
                .owner
                .unbounded_send(Control::Release(self.submitter.clone()));
        }
    }
}

struct Progress<R: Reactor> {
    events: DeviceEvents<R::Notifier>,
    shared_faults: Option<[Watch; 2]>,
    ctx: Arc<device::Context>,
    reactor: R,
    shared: Option<Box<CompletionDriver>>,
    routes: HashMap<u32, Route<R::Notifier>>,
    quarantined: bool,
    rx: mpsc::UnboundedReceiver<Control>,
    shutdown: Arc<AtomicU8>,
}

struct Route<N> {
    qp_fault: Watch,
    cq_faults: Option<[Watch; 2]>,
    submitter: Arc<Submitter<QueuePair>>,
    fd: Option<Box<FdCompletion<N>>>,
    released: bool,
    flushing: bool,
}

impl<R: Reactor> Progress<R> {
    fn create(
        &mut self,
        pd: Arc<ProtectionDomain>,
        attr: QpInitAttr,
        owner: mpsc::UnboundedSender<Control>,
    ) -> Result<Endpoint> {
        if self.shutdown.load(Ordering::Acquire) != RUNNING {
            return Err(Error::ConnectionFault("driver shutting down"));
        }
        if !self.ctx.ptr_eq(pd.context()) || attr.qp_type != QpType::Rc {
            return Err(Error::InvalidArg(
                "expected an RC QP on the driver's context".into(),
            ));
        }
        let depth = |n| {
            i32::try_from(n)
                .ok()
                .filter(|&n| n > 0)
                .ok_or_else(|| Error::InvalidArg("invalid queue depth".into()))
        };
        let send_depth = depth(attr.max_send_wr)?;
        let recv_depth = depth(attr.max_recv_wr)?;
        let mut fd = None;
        let mut cq_faults = None;
        let driver = match &mut self.shared {
            Some(driver) => driver.as_mut(),
            None => {
                let pair =
                    FdCompletion::new(self.ctx.clone(), send_depth, recv_depth, &self.reactor)?;
                cq_faults = Some(self.events.watch_cqs(pair.driver.cqs()));
                &mut fd.insert(Box::new(pair)).driver
            }
        };
        let (send, recv) = driver.cqs();
        let qp = pd.create_qp(send, recv, &attr)?;
        let qp_fault = self.events.watch_qp(&qp);
        let number = qp.qp_num();
        if self.routes.contains_key(&number) {
            return Err(Error::ConnectionFault("duplicate QP number"));
        }
        let limits = |depth| Limits {
            depth,
            operations: depth as usize,
        };
        let submitter = driver.attach(qp, limits(attr.max_send_wr), limits(attr.max_recv_wr))?;
        let endpoint = Endpoint {
            submitter: Arc::downgrade(&submitter),
            owner,
        };
        self.routes.insert(
            number,
            Route {
                qp_fault,
                cq_faults,
                submitter,
                fd,
                released: false,
                flushing: false,
            },
        );
        Ok(endpoint)
    }

    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        self.events.poll(cx, &self.ctx, &self.reactor)?;
        if self
            .shared_faults
            .as_ref()
            .is_some_and(|cqs| cqs.iter().any(Watch::failed))
        {
            return Poll::Ready(Err(Error::ConnectionFault(
                "shared completion queue failed",
            )));
        }
        // Register the control waker before checking the shutdown flag. Limit
        // setup work so a burst of connections cannot starve completion polling.
        let mut more = true;
        for _ in 0..32 {
            match self.rx.poll_next_unpin(cx) {
                Poll::Ready(Some(Control::Create {
                    pd,
                    attr,
                    owner,
                    reply,
                })) => {
                    if !reply.is_canceled() {
                        // A cancelled reply drops the endpoint and requests retirement.
                        let _ = reply.send(self.create(pd, attr, owner));
                    }
                }
                Poll::Ready(Some(Control::Release(endpoint))) => {
                    // An async fault may already have retired this QP and
                    // allowed its number to be reused by a new connection.
                    if let Some(qp) = endpoint.upgrade()
                        && let Some(route) = self.routes.get_mut(&qp.registry.qp_num())
                        && Arc::ptr_eq(&route.submitter, &qp)
                    {
                        route.released = true;
                    }
                }
                Poll::Ready(Some(Control::Wake)) => {}
                Poll::Ready(None) => {
                    self.shutdown.fetch_max(GRACEFUL, Ordering::AcqRel);
                    more = false;
                    break;
                }
                Poll::Pending => {
                    more = false;
                    break;
                }
            }
        }
        let shutdown = self.shutdown.load(Ordering::Acquire);
        if let Some(driver) = &mut self.shared {
            driver.sweep()?;
            more = true;
        }
        let mut retired = Vec::new();
        for (&number, route) in &mut self.routes {
            if route
                .cq_faults
                .as_ref()
                .is_some_and(|cqs| cqs.iter().any(Watch::failed))
            {
                // A dedicated CQ is unusable. Dropping its driver quarantines
                // unresolved work without taking down other FD routes.
                route.submitter.stop();
                self.quarantined |= !route.submitter.registry.drained();
                retired.push(number);
                continue;
            }
            if route.qp_fault.failed() && !route.released {
                route.submitter.stop();
                route.released = true;
                if let Some(fd) = &mut route.fd {
                    fd.recheck();
                }
            }
            if let Some(fd) = &mut route.fd
                && let Poll::Ready(result) = fd.poll_progress(cx)
            {
                result?;
                more = true;
            }
            if shutdown == RUNNING && !route.released {
                continue;
            }
            let graceful = shutdown == GRACEFUL && !route.released;
            let registry = &route.submitter.registry;
            if !route.flushing {
                let send_ready = registry.quiesce(Direction::Send, cx, graceful)?;
                if graceful && !send_ready {
                    continue;
                }
                let recv_ready = registry.quiesce(Direction::Recv, cx, false)?;
                if !send_ready || !recv_ready {
                    continue;
                }
            }
            if registry.drained() {
                let driver = match &mut route.fd {
                    Some(fd) => &mut fd.driver,
                    None => self.shared.as_deref_mut().expect("missing shared CQ pair"),
                };
                driver.retire(number)?;
                retired.push(number);
            } else if !route.flushing {
                route.submitter.qp.to_error()?;
                route.flushing = true;
                if let Some(fd) = &mut route.fd {
                    fd.recheck();
                }
                more = true;
            }
        }
        for number in retired {
            self.routes.remove(&number);
        }
        if shutdown != RUNNING && self.routes.is_empty() {
            if self.quarantined {
                return Poll::Ready(Err(Error::ConnectionFault(
                    "unresolved operations quarantined after CQ failure",
                )));
            }
            return Poll::Ready(Ok(()));
        }
        if more {
            cx.waker().wake_by_ref();
        }
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v3::completion::fd::tests::TestReactor;
    use futures::FutureExt;
    use std::sync::atomic::AtomicBool;
    use std::task::{Wake, Waker};

    #[derive(Default)]
    struct Signal(AtomicBool);

    impl Wake for Signal {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::Release);
        }
    }

    #[test_log::test]
    fn idle_driver_parks_or_yields_and_control_wakes_it() {
        let ctx = require_rdma_device!();
        for mode in [CompletionMode::Fd, CompletionMode::BusyPoll] {
            let (handle, driver) = RdmaDriver::builder()
                .reactor(TestReactor)
                .completion_mode(mode)
                .build(ctx.clone())
                .unwrap();
            let signal = Arc::new(Signal::default());
            let waker = Waker::from(signal.clone());
            let mut cx = Context::from_waker(&waker);
            let mut run = Box::pin(driver.run());
            assert!(run.as_mut().poll(&mut cx).is_pending());
            assert_eq!(
                signal.0.swap(false, Ordering::AcqRel),
                mode == CompletionMode::BusyPoll
            );
            let other = handle.clone();
            std::thread::spawn(move || other.shutdown()).join().unwrap();
            assert!(signal.0.load(Ordering::Acquire));
            handle.abort();
            handle.shutdown();
            assert!(matches!(run.as_mut().poll(&mut cx), Poll::Ready(Ok(()))));
        }
    }

    #[test_log::test]
    fn driver_loss_rejects_queued_and_late_setup() {
        let ctx = require_rdma_device!();
        let pd = ctx.alloc_pd().unwrap();
        let (handle, driver) = RdmaDriver::builder()
            .reactor(TestReactor)
            .build(ctx)
            .unwrap();
        let mut queued = Box::pin(handle.create_qp(pd.clone(), QpInitAttr::default()));
        assert!(queued.as_mut().now_or_never().is_none());
        drop(driver);
        assert!(matches!(
            queued.now_or_never(),
            Some(Err(Error::ConnectionFault(_)))
        ));
        assert!(matches!(
            handle.create_qp(pd, QpInitAttr::default()).now_or_never(),
            Some(Err(Error::ConnectionFault(_)))
        ));
    }

    #[cfg(feature = "tokio")]
    #[test_log::test(tokio::test(flavor = "current_thread"))]
    async fn spawned_driver_shares_the_executor_and_exits_on_request() {
        use std::time::Duration;
        let ctx = require_rdma_device!();
        for mode in [CompletionMode::Fd, CompletionMode::BusyPoll] {
            let (handle, driver) = RdmaDriver::builder()
                .reactor(crate::v3::TokioReactor)
                .completion_mode(mode)
                .build(ctx.clone())
                .unwrap();
            let progress = tokio::spawn(driver.run());
            tokio::task::yield_now().await;
            assert!(!progress.is_finished());
            handle.shutdown();
            tokio::time::timeout(Duration::from_secs(2), progress)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
        }
    }

    #[test_log::test]
    fn setup_is_driven_externally_and_last_factory_drop_exits() {
        let ctx = require_rdma_device!();
        let pd = ctx.alloc_pd().unwrap();
        let (handle, driver) = RdmaDriver::builder()
            .reactor(TestReactor)
            .build(ctx)
            .unwrap();
        let mut run = Box::pin(driver.run());
        let attr = QpInitAttr {
            max_recv_wr: 0,
            ..Default::default()
        };
        let mut create = Box::pin(handle.create_qp(pd, attr));
        assert!(create.as_mut().now_or_never().is_none());
        assert!(run.as_mut().now_or_never().is_none());
        assert!(matches!(
            create.now_or_never(),
            Some(Err(Error::InvalidArg(_)))
        ));
        let last = handle.clone();
        drop(handle);
        assert!(run.as_mut().now_or_never().is_none());
        drop(last);
        assert!(matches!(run.now_or_never(), Some(Ok(()))));
    }
}
