//! Explicitly driven completion progress. Only lifecycle requests cross the
//! control channel; work requests go directly from application tasks to verbs.

use std::collections::HashMap;
use std::future::poll_fn;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Weak};
use std::task::{Context, Poll};

use futures::StreamExt;
use futures::channel::{mpsc, oneshot};

use super::cm::{Connection, Resolving, Source, VerbsQp};
use super::completion::{CompletionDriver, fd::FdCompletion};
use super::events::{DeviceEvents, Watch};
use super::op::private::Direction;
use super::post::Submitter;
use super::qp::Lifecycle;
use super::receive::{Inbox, Managed};
use super::registry::Limits;
use super::{CloseReason, PoolConfig, PreparedQueuePair, QueuePair, Reactor};
use crate::device;
use crate::pd::ProtectionDomain;
use crate::qp::QpInitAttr;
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
    /// retrieve events from that context outside v3. For CM connections use
    /// [`crate::cm::RdmaCmDeviceList::context_by_name`], not a separately
    /// opened verbs context, even for the same device.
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
            listeners: Vec::new(),
            resolving: Vec::new(),
            routes: HashMap::new(),
            quarantined: false,
            rx,
            shutdown,
        };
        let progress = Box::pin(poll_fn(move |cx| state.poll(cx)));
        Ok((handle, RdmaDriver { progress }))
    }
}

pub(super) const RUNNING: u8 = 0;
const GRACEFUL: u8 = 1;
const ABORT: u8 = 2;
const SETUP_BUDGET: usize = 32;

struct Setup {
    owner: mpsc::UnboundedSender<Control>,
    reply: oneshot::Sender<Result<Endpoint>>,
}

enum Control {
    #[cfg(test)]
    Create {
        pd: Arc<ProtectionDomain>,
        attr: QpInitAttr,
        setup: Setup,
    },
    Listen {
        addr: SocketAddr,
        accepts: mpsc::UnboundedReceiver<Setup>,
        reply: oneshot::Sender<Result<SocketAddr>>,
    },
    Resolve(SocketAddr, Setup),
    Establish {
        qp: Weak<Submitter<VerbsQp>>,
        receives: Option<Box<Managed>>,
        reply: oneshot::Sender<Result<()>>,
    },
    Wake,
}

const EXITED: Error = Error::ConnectionFault("driver exited");
const SHUTDOWN: Error = Error::ConnectionFault("driver shutting down");

/// A bound RC listener. Dropping it does not affect previously accepted QPs.
pub struct Listener {
    addr: SocketAddr,
    driver: DriverHandle,
    accepts: mpsc::UnboundedSender<Setup>,
}

impl Listener {
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Wait for a request and create its QP without starting the handshake.
    pub async fn prepare_accept(&self) -> Result<PreparedQueuePair> {
        let (setup, rx) = self.driver.setup()?;
        self.accepts
            .unbounded_send(setup)
            .map_err(|_| Error::ConnectionFault("listener closed"))?;
        rx.await
            .map_err(|_| self.driver.setup_error())?
            .map(PreparedQueuePair)
    }

    pub async fn accept(&self) -> Result<QueuePair> {
        self.prepare_accept().await?.connect().await
    }

    /// Prepost managed message buffers before accepting the connection.
    pub async fn accept_with_receive_pool(&self, config: PoolConfig) -> Result<QueuePair> {
        self.prepare_accept().await?.connect_managed(config).await
    }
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

    fn setup_error(&self) -> Error {
        if self.shutdown.load(Ordering::Acquire) == RUNNING {
            EXITED
        } else {
            SHUTDOWN
        }
    }

    fn setup(&self) -> Result<(Setup, oneshot::Receiver<Result<Endpoint>>)> {
        if self.shutdown.load(Ordering::Acquire) != RUNNING {
            return Err(SHUTDOWN);
        }
        let (reply, rx) = oneshot::channel();
        Ok((
            Setup {
                owner: self.tx.clone(),
                reply,
            },
            rx,
        ))
    }

    /// Bind an RC listener. Port zero requests an ephemeral CM port.
    pub async fn listen(&self, addr: SocketAddr) -> Result<Listener> {
        if self.shutdown.load(Ordering::Acquire) != RUNNING {
            return Err(SHUTDOWN);
        }
        let (tx, accepts) = mpsc::unbounded();
        let (reply, rx) = oneshot::channel();
        self.tx
            .unbounded_send(Control::Listen {
                addr,
                accepts,
                reply,
            })
            .map_err(|_| EXITED)?;
        let addr = rx.await.map_err(|_| self.setup_error())??;
        Ok(Listener {
            addr,
            driver: self.clone(),
            accepts: tx,
        })
    }

    /// Resolve the peer and create an RC QP ready for preposted receives.
    pub async fn prepare_connect(&self, addr: SocketAddr) -> Result<PreparedQueuePair> {
        let (setup, rx) = self.setup()?;
        self.tx
            .unbounded_send(Control::Resolve(addr, setup))
            .map_err(|_| EXITED)?;
        rx.await
            .map_err(|_| self.setup_error())?
            .map(PreparedQueuePair)
    }

    pub async fn connect(&self, addr: SocketAddr) -> Result<QueuePair> {
        self.prepare_connect(addr).await?.connect().await
    }

    /// Prepost managed message buffers before initiating the handshake.
    pub async fn connect_with_receive_pool(
        &self,
        addr: SocketAddr,
        config: PoolConfig,
    ) -> Result<QueuePair> {
        self.prepare_connect(addr)
            .await?
            .connect_managed(config)
            .await
    }

    #[cfg(test)]
    pub(super) async fn create_qp(
        &self,
        pd: Arc<ProtectionDomain>,
        attr: QpInitAttr,
    ) -> Result<Endpoint> {
        let (setup, rx) = self.setup()?;
        self.tx
            .unbounded_send(Control::Create { pd, attr, setup })
            .map_err(|_| EXITED)?;
        rx.await.map_err(|_| EXITED)?
    }
}

/// The application-side owner, distinct from the driver's route and tickets.
pub(super) struct Endpoint {
    pub(super) submitter: Weak<Submitter<VerbsQp>>,
    pub(super) pd: Arc<ProtectionDomain>,
    pub(super) life: Arc<Lifecycle>,
    pub(super) inbox: Option<Inbox>,
    owner: mpsc::UnboundedSender<Control>,
}

impl Endpoint {
    pub(super) async fn establish(&self, receives: Option<Box<Managed>>) -> Result<()> {
        let (reply, rx) = oneshot::channel();
        self.owner
            .unbounded_send(Control::Establish {
                qp: self.submitter.clone(),
                receives,
                reply,
            })
            .map_err(|_| EXITED)?;
        rx.await.map_err(|_| EXITED)?
    }

    fn request(&self, level: u8) {
        if self.life.request.fetch_max(level, Ordering::AcqRel) < level {
            let _ = self.owner.unbounded_send(Control::Wake);
        }
    }

    pub(super) fn request_close(&self) {
        if let Some(qp) = self.submitter.upgrade() {
            qp.registry.stop_admission(Direction::Send);
        }
        self.request(GRACEFUL);
    }

    pub(super) fn abort_with(&self, reason: CloseReason) {
        if let Some(qp) = self.submitter.upgrade() {
            qp.stop();
        }
        self.life.finish(reason);
        self.request(ABORT);
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.abort_with(CloseReason::LocalAbort);
    }
}

struct Listening<N> {
    source: Source<N>,
    accepts: mpsc::UnboundedReceiver<Setup>,
    pending: Option<Setup>,
}

struct Progress<R: Reactor> {
    events: DeviceEvents<R::Notifier>,
    shared_faults: Option<[Watch; 2]>,
    ctx: Arc<device::Context>,
    reactor: R,
    shared: Option<Box<CompletionDriver>>,
    listeners: Vec<Listening<R::Notifier>>,
    resolving: Vec<(Resolving<R::Notifier>, Setup)>,
    routes: HashMap<u32, Route<R::Notifier>>,
    quarantined: bool,
    rx: mpsc::UnboundedReceiver<Control>,
    shutdown: Arc<AtomicU8>,
}

struct Route<N> {
    qp_fault: Watch,
    cq_faults: Option<[Watch; 2]>,
    submitter: Arc<Submitter<VerbsQp>>,
    fd: Option<Box<FdCompletion<N>>>,
    cm: Option<Connection<N>>,
    receives: Option<Box<Managed>>,
    life: Arc<Lifecycle>,
    flushing: bool,
}

impl<N> Route<N> {
    fn terminate(&self, reason: CloseReason) {
        self.submitter.stop();
        self.life.request.store(ABORT, Ordering::Release);
        self.life.finish(reason);
    }

    fn quiesce(&self, cx: &mut Context<'_>, graceful: bool) -> Result<bool> {
        let registry = &self.submitter.registry;
        let sends = registry.quiesce(Direction::Send, cx, graceful)?;
        if graceful && !sends {
            return Ok(false);
        }
        let receives = registry.quiesce(Direction::Recv, cx, false)?;
        Ok(sends && receives)
    }
}

impl<N> Drop for Route<N> {
    fn drop(&mut self) {
        self.terminate(CloseReason::DriverExited);
    }
}

impl<R: Reactor> Progress<R> {
    fn create(
        &mut self,
        pd: Arc<ProtectionDomain>,
        attr: QpInitAttr,
        owner: mpsc::UnboundedSender<Control>,
        cm: Option<Connection<R::Notifier>>,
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
        let qp = match &cm {
            Some(cm) => cm.create_qp(&pd, &attr, send, recv)?,
            None => VerbsQp::Raw(pd.create_qp(send, recv, &attr)?),
        };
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
        let life = Arc::new(Lifecycle::new());
        let endpoint = Endpoint {
            submitter: Arc::downgrade(&submitter),
            pd,
            life: life.clone(),
            inbox: None,
            owner,
        };
        self.routes.insert(
            number,
            Route {
                qp_fault,
                cq_faults,
                submitter,
                fd,
                cm,
                receives: None,
                life,
                flushing: false,
            },
        );
        Ok(endpoint)
    }

    fn control(&mut self, cx: &mut Context<'_>, message: Control) {
        let running = self.shutdown.load(Ordering::Acquire) == RUNNING;
        match message {
            #[cfg(test)]
            Control::Create { pd, attr, setup } => {
                if !setup.reply.is_canceled() {
                    let _ = setup.reply.send(self.create(pd, attr, setup.owner, None));
                }
            }
            Control::Listen {
                addr,
                accepts,
                reply,
            } => {
                if !running {
                    let _ = reply.send(Err(SHUTDOWN));
                } else if !reply.is_canceled() {
                    let result = Source::listen(&self.reactor, addr).map(|(source, addr)| {
                        self.listeners.push(Listening {
                            source,
                            accepts,
                            pending: None,
                        });
                        addr
                    });
                    let _ = reply.send(result);
                }
            }
            Control::Resolve(addr, setup) => {
                if !running {
                    let _ = setup.reply.send(Err(SHUTDOWN));
                } else if !setup.reply.is_canceled() {
                    match Resolving::new(&self.reactor, addr) {
                        Ok(resolve) => self.resolving.push((resolve, setup)),
                        Err(error) => {
                            let _ = setup.reply.send(Err(error));
                        }
                    }
                }
            }
            Control::Establish {
                qp,
                mut receives,
                reply,
            } => {
                let route = qp.upgrade().and_then(|qp| {
                    self.routes
                        .get_mut(&qp.registry.qp_num())
                        .filter(|route| Arc::ptr_eq(&route.submitter, &qp))
                });
                if !running {
                    let _ = reply.send(Err(SHUTDOWN));
                } else if let Some(route) = route
                    && route.life.request.load(Ordering::Acquire) == RUNNING
                    && let Some(cm) = &mut route.cm
                {
                    if reply.is_canceled() {
                        return;
                    }
                    if let Some(pool) = &mut receives
                        && let Err(error) = pool.refill(cx, &route.submitter)
                    {
                        route.terminate(CloseReason::QpFailure);
                        let _ = reply.send(Err(error));
                        return;
                    }
                    route.receives = receives;
                    if cm.establish(reply).is_err() {
                        route.terminate(CloseReason::CmFailure);
                    }
                } else {
                    let _ = reply.send(Err(Error::ConnectionFault("QP closed during setup")));
                }
            }
            Control::Wake => {}
        }
    }

    fn poll_setup(&mut self, cx: &mut Context<'_>) {
        let mut ready = Vec::new();
        let mut index = 0;
        while index < self.resolving.len() && ready.len() < SETUP_BUDGET {
            let (resolve, setup) = &mut self.resolving[index];
            if setup.reply.poll_canceled(cx).is_ready() {
                self.resolving.swap_remove(index);
                continue;
            }
            match resolve.poll(cx, &self.ctx) {
                Poll::Pending => index += 1,
                Poll::Ready(result) => {
                    let (resolve, setup) = self.resolving.swap_remove(index);
                    ready.push((setup, result.map(|()| resolve.into_connection())));
                }
            }
        }
        self.listeners.retain_mut(|listener| {
            if ready.len() == SETUP_BUDGET {
                return true;
            }
            if listener.pending.is_none() {
                match listener.accepts.poll_next_unpin(cx) {
                    Poll::Pending => return true,
                    Poll::Ready(None) => return false,
                    Poll::Ready(setup) => listener.pending = setup,
                }
            }
            let setup = listener.pending.as_mut().expect("queued accept");
            if setup.reply.poll_canceled(cx).is_ready() {
                listener.pending = None;
            } else {
                let Poll::Ready(result) = listener.source.poll_request(cx, &self.reactor) else {
                    return true;
                };
                ready.push((listener.pending.take().unwrap(), result));
            }
            // One request per listener per turn. Register for the next waiter.
            cx.waker().wake_by_ref();
            true
        });
        if ready.len() == SETUP_BUDGET {
            cx.waker().wake_by_ref();
        }
        for (setup, connection) in ready {
            if !setup.reply.is_canceled() {
                let result = connection.and_then(|cm| {
                    self.create(
                        self.ctx.alloc_pd()?,
                        QpInitAttr::default(),
                        setup.owner,
                        Some(cm),
                    )
                });
                // Cancellation after creation drops the endpoint and forces retirement.
                let _ = setup.reply.send(result);
            }
        }
    }

    fn fail_all(&self, reason: CloseReason) {
        for route in self.routes.values() {
            route.terminate(reason);
        }
    }

    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        self.events
            .poll(cx, &self.ctx, &self.reactor)
            .inspect_err(|_| self.fail_all(CloseReason::DeviceFailure))?;
        if self
            .shared_faults
            .as_ref()
            .is_some_and(|cqs| cqs.iter().any(Watch::failed))
        {
            self.fail_all(CloseReason::CqFailure);
            return Poll::Ready(Err(Error::ConnectionFault(
                "shared completion queue failed",
            )));
        }
        // Register the control waker before checking the shutdown flag. Limit
        // setup work so a burst of connections cannot starve completion polling.
        let mut more = true;
        for _ in 0..SETUP_BUDGET {
            match self.rx.poll_next_unpin(cx) {
                Poll::Ready(Some(message)) => self.control(cx, message),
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
        if shutdown == RUNNING {
            self.poll_setup(cx);
        } else {
            self.listeners.clear();
            self.resolving.clear();
        }
        if let Some(driver) = &mut self.shared {
            driver
                .sweep_with(|number, error| {
                    let route = self.routes.get(&number).ok_or(error)?;
                    route.terminate(CloseReason::QpFailure);
                    Ok(())
                })
                .inspect_err(|_| self.fail_all(CloseReason::CqFailure))?;
            more = true;
        }
        let mut retired = Vec::new();
        let mut closing = Vec::new();
        for (&number, route) in &mut self.routes {
            if let Some(cm) = &mut route.cm
                && let Some(reason) = cm.poll(cx)
            {
                route.terminate(reason);
                if let Some(fd) = &mut route.fd {
                    fd.recheck();
                }
            }
            let mut cq_failed = route
                .cq_faults
                .as_ref()
                .is_some_and(|cqs| cqs.iter().any(Watch::failed));
            if route.qp_fault.failed() {
                route.terminate(CloseReason::QpFailure);
                if let Some(fd) = &mut route.fd {
                    fd.recheck();
                }
            }
            if !cq_failed
                && let Some(fd) = &mut route.fd
                && let Poll::Ready(result) = fd.poll_progress(cx)
            {
                if let Err(error) = result {
                    tracing::error!(number, %error, "dedicated CQ progress failed");
                    cq_failed = true;
                }
                more = true;
            }
            if cq_failed {
                // A dedicated CQ is unusable. Dropping its driver quarantines
                // unresolved work without taking down other FD routes.
                route.terminate(CloseReason::CqFailure);
                self.quarantined |= !route.submitter.registry.drained();
                retired.push(number);
                continue;
            }
            let request = shutdown.max(route.life.request.load(Ordering::Acquire));
            let graceful = request == GRACEFUL;
            let quiesced = if request == RUNNING || route.flushing {
                false
            } else {
                match route.quiesce(cx, graceful) {
                    Ok(ready) => ready,
                    Err(error) => {
                        tracing::error!(number, %error, "quarantining disputed QP");
                        route.terminate(CloseReason::QpFailure);
                        self.quarantined = true;
                        retired.push(number);
                        continue;
                    }
                }
            };
            // The peer may need another receive before it can make progress
            // on our accepted sends. Keep reposting until the send drain ends.
            let replenish = request == RUNNING || (graceful && !quiesced);
            if let Some(pool) = &mut route.receives
                && let Err(error) = pool.progress(cx, &route.submitter, replenish)
            {
                if request == ABORT {
                    tracing::debug!(number, %error, "managed receive ended during teardown");
                } else {
                    tracing::error!(number, %error, "managed receive failed");
                    pool.fail(error);
                    route.terminate(CloseReason::QpFailure);
                    route.receives = None;
                    more = true;
                    continue;
                }
            }
            if request == RUNNING {
                continue;
            }
            if !graceful {
                route.terminate(CloseReason::LocalAbort);
                route.receives = None;
            }
            if quiesced || route.flushing {
                closing.push((number, route, graceful));
            }
        }

        // Finish this turn's reposts before disconnecting any local peer.
        // SIW can flush the peer RQ during disconnect, then accept a late
        // userspace repost that will never receive a flush completion.
        for (number, route, graceful) in closing {
            let registry = &route.submitter.registry;
            if !route.flushing {
                // Detach remaining tickets; the registry still retains posted
                // buffers until their terminal CQEs arrive.
                route.receives = None;
                if let Some(cm) = &mut route.cm {
                    match cm.disconnect(graceful) {
                        Ok(true) => continue,
                        Ok(false) => {}
                        Err(error) => {
                            tracing::warn!(number, %error, "CM disconnect failed");
                            route.terminate(CloseReason::CmFailure);
                        }
                    }
                }
                route.life.finish(CloseReason::LocalClose);
            }
            if registry.drained() {
                let driver = match &mut route.fd {
                    Some(fd) => &mut fd.driver,
                    None => self.shared.as_deref_mut().expect("missing shared CQ pair"),
                };
                driver.retire(number)?;
                retired.push(number);
            } else if !route.flushing {
                if let Err(error) = route.submitter.qp.to_error() {
                    tracing::error!(number, %error, "quarantining QP after failed ERR transition");
                    route.terminate(CloseReason::QpFailure);
                    self.quarantined = true;
                    retired.push(number);
                    continue;
                }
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
                    "unresolved operations quarantined after QP or CQ failure",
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
    async fn listener_survives_cancelled_accept_and_stops_with_driver() {
        use std::time::Duration;
        let ctx = require_rdma_device!();
        for mode in [CompletionMode::Fd, CompletionMode::BusyPoll] {
            tokio::time::timeout(Duration::from_secs(5), async {
                let (handle, driver) = RdmaDriver::builder()
                    .reactor(crate::v3::TokioReactor)
                    .completion_mode(mode)
                    .build(ctx.clone())
                    .unwrap();
                let progress = tokio::spawn(driver.run());
                let listener = handle.listen("0.0.0.0:0".parse().unwrap()).await.unwrap();
                assert_ne!(listener.local_addr().port(), 0);
                let mut cancelled = Box::pin(listener.accept());
                assert!(cancelled.as_mut().now_or_never().is_none());
                tokio::task::yield_now().await;
                drop(cancelled);
                let mut waiting = Box::pin(listener.accept());
                assert!(waiting.as_mut().now_or_never().is_none());
                tokio::task::yield_now().await;
                handle.shutdown();
                assert!(waiting.await.is_err());
                progress.await.unwrap().unwrap();
                assert!(listener.accept().await.is_err());
            })
            .await
            .unwrap();
        }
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
