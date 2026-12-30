//! Explicitly driven completion progress. Only lifecycle requests cross the
//! control channel; work requests go directly from application tasks to verbs.

use std::collections::HashMap;
use std::future::poll_fn;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use futures::StreamExt;
use futures::channel::{mpsc, oneshot};
use futures::future::BoxFuture;

use super::cm::{Connection, Resolving, Source, VerbsQp};
use super::completion::{CompletionDriver, fd::FdCompletion};
use super::events::{DeviceEvents, Watch};
use super::op::private::Direction;
use super::post::Submitter;
use super::qp::Lifecycle;
use super::receive::{Inbox, Managed};
use super::registry::Limits;
use super::{
    CloseReason, CmHandshake, FdNotifier, PoolConfig, PreparedQueuePair, QueuePair, Reactor,
};
use crate::device;
use crate::pd::ProtectionDomain;
use crate::qp::QpInitAttr;
use crate::wr::QpType;
use crate::{Error, Result};

/// How the driver shares completion queues and waits for new completions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CompletionMode {
    /// Dedicated queues per QP. Park on completion notifications when idle.
    #[default]
    Fd,
    /// One notification channel and CQ pair per driver. Park when idle.
    /// Each direction reserves up to 4096 entries, capped at the device's `max_cqe`.
    /// Setup returns [`Error::WouldBlock`] if either budget is exhausted.
    /// A CQ failure affects every QP on this driver.
    SharedFd,
    /// Like [`Self::SharedFd`], with explicit aggregate send and receive
    /// budgets for all live QPs instead of the device-capped preset.
    SharedFdSized(QueueDepths),
    /// Shared queues. Poll one bounded batch per direction and yield.
    BusyPoll,
}

#[cfg(test)]
impl CompletionMode {
    pub(super) const SHARED_FD: Self = Self::SharedFdSized(QueueDepths {
        send: 128,
        recv: 260,
    });
    pub(super) const TEST_MODES: [Self; 3] = [Self::Fd, Self::SHARED_FD, Self::BusyPoll];
}

fn shared_fd_depth(max_cqe: i32) -> Result<i32> {
    if max_cqe <= 0 {
        return Err(Error::InvalidArg("invalid device max_cqe".into()));
    }
    Ok(max_cqe.min(4096))
}

/// The application must spawn or otherwise drive [`Self::run`] independently
/// of operation futures. Construction starts no tasks or threads.
#[must_use = "the application must drive RdmaDriver::run"]
pub struct RdmaDriver {
    progress: Pin<Box<dyn Future<Output = Result<()>> + Send>>,
}

impl RdmaDriver {
    /// Start configuring a driver with dedicated completion queues by default.
    pub fn builder() -> DriverBuilder<()> {
        DriverBuilder {
            reactor: (),
            mode: CompletionMode::default(),
            disconnect_timeout: Duration::from_secs(5),
            abort_timeout: Duration::from_secs(5),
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
    disconnect_timeout: Duration,
    abort_timeout: Duration,
}

impl<R> DriverBuilder<R> {
    /// Set the runtime adapter for readiness notifications and timers.
    pub fn reactor<T: Reactor>(self, reactor: T) -> DriverBuilder<T> {
        DriverBuilder {
            reactor,
            mode: self.mode,
            disconnect_timeout: self.disconnect_timeout,
            abort_timeout: self.abort_timeout,
        }
    }

    /// Select the completion queue layout and polling strategy.
    pub fn completion_mode(mut self, mode: CompletionMode) -> Self {
        self.mode = mode;
        self
    }

    /// Bound the per-QP wait for a CM event after a local disconnect or
    /// unexpected work request flush. Defaults to five seconds. This
    /// does not bound graceful send draining or authorize DMA buffer reuse.
    pub fn disconnect_timeout(mut self, timeout: Duration) -> Self {
        self.disconnect_timeout = timeout;
        self
    }

    /// Bound driver-wide forced draining after [`DriverHandle::abort`].
    /// Defaults to five seconds. Expiry never authorizes buffer reuse.
    pub fn abort_timeout(mut self, timeout: Duration) -> Self {
        self.abort_timeout = timeout;
        self
    }
}

impl<R: Reactor + 'static> DriverBuilder<R> {
    /// Build an unspawned driver. Once running, v3 owns consumption of this
    /// context's asynchronous device events and sets its async fd nonblocking.
    /// Drivers sharing a context coordinate automatically. Do not concurrently
    /// retrieve events from that context outside v3. For CM connections use
    /// [`super::resolve_context`] or [`crate::cm::RdmaCmDeviceList::context_by_name`], not a separately
    /// opened verbs context, even for the same device.
    pub fn build(self, ctx: Arc<device::Context>) -> Result<(DriverHandle, RdmaDriver)> {
        let (handle, mut state) = self.build_progress(ctx)?;
        let progress = Box::pin(poll_fn(move |cx| state.poll(cx)));
        Ok((handle, RdmaDriver { progress }))
    }

    fn build_progress(self, ctx: Arc<device::Context>) -> Result<(DriverHandle, Progress<R>)> {
        let events = DeviceEvents::new(&ctx);
        let shared_fd = |send, recv| {
            FdCompletion::new(ctx.clone(), send, recv, &self.reactor)
                .map(|fd| Queues::SharedFd(Box::new(fd)))
        };
        let mut queues = match self.mode {
            CompletionMode::Fd => Queues::Dedicated,
            CompletionMode::SharedFd => {
                let depth = shared_fd_depth(ctx.query_device()?.max_cqe)?;
                shared_fd(depth, depth)?
            }
            CompletionMode::SharedFdSized(depths) => {
                let (send, recv) = depths.cq_depths()?;
                shared_fd(send, recv)?
            }
            CompletionMode::BusyPoll => {
                let depth = ctx.query_device()?.max_cqe.min(1024);
                Queues::BusyPoll(Box::new(CompletionDriver::new(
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
        let state = Progress {
            shared_faults: queues.shared().map(|pair| events.watch_cqs(pair.cqs())),
            events,
            ctx,
            reactor: self.reactor,
            queues,
            listeners: Vec::new(),
            resolving: Vec::new(),
            routes: HashMap::new(),
            quarantined: false,
            disconnect_timeout: self.disconnect_timeout,
            abort_timeout: self.abort_timeout,
            abort_timer: None,
            expired: false,
            rx,
            shutdown,
        };
        Ok((handle, state))
    }
}

pub(super) const RUNNING: u8 = 0;
const GRACEFUL: u8 = 1;
pub(super) const ABORT: u8 = 2;
const SETUP_BUDGET: usize = 32;

/// Per-QP work queue depths, or aggregate CQ budgets for [`CompletionMode::SharedFdSized`].
/// Each QP reserves its full depths until retirement. Both values must be
/// positive and fit in an `i32`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueDepths {
    /// Send work queue depth or aggregate send completion budget.
    pub send: u32,
    /// Receive work queue depth or aggregate receive completion budget.
    pub recv: u32,
}

impl Default for QueueDepths {
    fn default() -> Self {
        let attr = QpInitAttr::default();
        Self {
            send: attr.max_send_wr,
            recv: attr.max_recv_wr,
        }
    }
}

impl QueueDepths {
    fn cq_depths(self) -> Result<(i32, i32)> {
        let depth = |n| {
            i32::try_from(n)
                .ok()
                .filter(|&n| n > 0)
                .ok_or_else(|| Error::InvalidArg("invalid queue depth".into()))
        };
        Ok((depth(self.send)?, depth(self.recv)?))
    }

    fn attributes(self) -> Result<QpInitAttr> {
        self.cq_depths()?;
        Ok(QpInitAttr {
            max_send_wr: self.send,
            max_recv_wr: self.recv,
            ..Default::default()
        })
    }
}

/// Per-connection settings for [`DriverHandle::connect_with`] and [`Listener::accept_with`].
/// By default the caller posts receives explicitly, using default queue depths.
#[derive(Clone, Copy, Debug, Default)]
pub struct ConnectionOptions {
    /// Work queue entries reserved for this connection.
    pub depths: QueueDepths,
    /// A private receive pool, preposted and replenished by the driver.
    pub receive_pool: Option<PoolConfig>,
}

impl ConnectionOptions {
    /// Set both per-connection work queue depths.
    #[must_use]
    pub fn depths(mut self, depths: QueueDepths) -> Self {
        self.depths = depths;
        self
    }

    /// Enable managed receives instead of explicit RECV submissions.
    #[must_use]
    pub fn receive_pool(mut self, config: PoolConfig) -> Self {
        self.receive_pool = Some(config);
        self
    }
}

struct Setup {
    attr: QpInitAttr,
    owner: mpsc::UnboundedSender<Control>,
    reply: oneshot::Sender<Result<PreparedQueuePair>>,
}

enum Control {
    #[cfg(test)]
    Create {
        pd: Arc<ProtectionDomain>,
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
        handshake: CmHandshake,
        reply: oneshot::Sender<Result<CmHandshake>>,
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
    /// Return the listener's bound address, including the port assigned by RDMA CM.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Wait for a request and create its QP for explicit preposting before
    /// [`PreparedQueuePair::establish`]. [`Error::ListenerClosed`] means
    /// the listener or its driver has stopped accepting connections.
    pub async fn prepare_accept(&self, depths: QueueDepths) -> Result<PreparedQueuePair> {
        self.prepare_accept_with_sge(depths, 1).await
    }

    pub(super) async fn prepare_accept_with_sge(
        &self,
        depths: QueueDepths,
        max_send_sge: u32,
    ) -> Result<PreparedQueuePair> {
        let mut attr = depths.attributes()?;
        attr.max_send_sge = max_send_sge;
        let (setup, rx) = self
            .driver
            .setup(attr)
            .map_err(|_| Error::ListenerClosed("driver shutting down"))?;
        self.accepts
            .unbounded_send(setup)
            .map_err(|_| Error::ListenerClosed("accept queue closed"))?;
        rx.await
            .map_err(|_| Error::ListenerClosed("accept queue closed"))?
    }

    /// Accept an RC connection with default depths and caller-posted receives.
    pub async fn accept(&self) -> Result<QueuePair> {
        self.accept_with(ConnectionOptions::default()).await
    }

    /// Accept one connection, preposting managed receives if configured.
    pub async fn accept_with(&self, options: ConnectionOptions) -> Result<QueuePair> {
        self.prepare_accept(options.depths)
            .await?
            .establish_with_pool(options.receive_pool)
            .await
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

    fn setup(
        &self,
        attr: QpInitAttr,
    ) -> Result<(Setup, oneshot::Receiver<Result<PreparedQueuePair>>)> {
        if self.shutdown.load(Ordering::Acquire) != RUNNING {
            return Err(SHUTDOWN);
        }
        let (reply, rx) = oneshot::channel();
        Ok((
            Setup {
                attr,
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

    /// Resolve the peer and create a QP for explicit preposting before
    /// [`PreparedQueuePair::establish`].
    pub async fn prepare_connect(
        &self,
        addr: SocketAddr,
        depths: QueueDepths,
    ) -> Result<PreparedQueuePair> {
        self.prepare_connect_with_sge(addr, depths, 1).await
    }

    pub(super) async fn prepare_connect_with_sge(
        &self,
        addr: SocketAddr,
        depths: QueueDepths,
        max_send_sge: u32,
    ) -> Result<PreparedQueuePair> {
        let mut attr = depths.attributes()?;
        attr.max_send_sge = max_send_sge;
        let (setup, rx) = self.setup(attr)?;
        self.tx
            .unbounded_send(Control::Resolve(addr, setup))
            .map_err(|_| EXITED)?;
        rx.await.map_err(|_| self.setup_error())?
    }

    /// Connect to an RC peer with default depths and caller-posted receives.
    pub async fn connect(&self, addr: SocketAddr) -> Result<QueuePair> {
        self.connect_with(addr, ConnectionOptions::default()).await
    }

    /// Connect to the peer, preposting managed receives if configured.
    pub async fn connect_with(
        &self,
        addr: SocketAddr,
        options: ConnectionOptions,
    ) -> Result<QueuePair> {
        self.prepare_connect(addr, options.depths)
            .await?
            .establish_with_pool(options.receive_pool)
            .await
    }

    #[cfg(test)]
    pub(super) async fn create_qp(
        &self,
        pd: Arc<ProtectionDomain>,
        attr: QpInitAttr,
    ) -> Result<Endpoint> {
        let (setup, rx) = self.setup(attr)?;
        self.tx
            .unbounded_send(Control::Create { pd, setup })
            .map_err(|_| EXITED)?;
        rx.await.map_err(|_| EXITED)?.map(|prepared| prepared.0)
    }
}

/// The application-side owner, distinct from the driver's route and tickets.
pub(super) struct Endpoint {
    pub(super) peer_addr: Option<SocketAddr>,
    pub(super) submitter: Weak<Submitter<VerbsQp>>,
    pub(super) pd: Arc<ProtectionDomain>,
    pub(super) life: Arc<Lifecycle>,
    pub(super) inbox: Option<Inbox>,
    owner: mpsc::UnboundedSender<Control>,
}

impl Endpoint {
    pub(super) async fn establish(
        &self,
        receives: Option<Box<Managed>>,
        handshake: CmHandshake,
    ) -> Result<CmHandshake> {
        let (reply, rx) = oneshot::channel();
        self.owner
            .unbounded_send(Control::Establish {
                qp: self.submitter.clone(),
                receives,
                handshake,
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

enum Queues<N> {
    Dedicated,
    SharedFd(Box<FdCompletion<N>>),
    BusyPoll(Box<CompletionDriver>),
}

impl<N: FdNotifier> Queues<N> {
    fn shared(&mut self) -> Option<&mut CompletionDriver> {
        match self {
            Self::Dedicated => None,
            Self::SharedFd(fd) => Some(&mut fd.driver),
            Self::BusyPoll(driver) => Some(driver),
        }
    }

    fn recheck(&mut self, route: &mut Route<N>) {
        match self {
            Self::Dedicated => route
                .fd
                .as_mut()
                .expect("missing dedicated CQ pair")
                .recheck(),
            Self::SharedFd(fd) => fd.recheck(),
            Self::BusyPoll(_) => {}
        }
    }
}

struct Progress<R: Reactor> {
    events: DeviceEvents<R::Notifier>,
    shared_faults: Option<[Watch; 2]>,
    ctx: Arc<device::Context>,
    reactor: R,
    queues: Queues<R::Notifier>,
    listeners: Vec<Listening<R::Notifier>>,
    resolving: Vec<(Resolving<R::Notifier>, Setup)>,
    routes: HashMap<u32, Route<R::Notifier>>,
    quarantined: bool,
    disconnect_timeout: Duration,
    abort_timeout: Duration,
    abort_timer: Option<BoxFuture<'static, ()>>,
    expired: bool,
    rx: mpsc::UnboundedReceiver<Control>,
    shutdown: Arc<AtomicU8>,
}

struct Route<N> {
    qp_fault: Watch,
    cq_faults: Option<[Watch; 2]>,
    submitter: Arc<Submitter<VerbsQp>>,
    fd: Option<Box<FdCompletion<N>>>,
    cm: Connection<N>,
    receives: Option<Box<Managed>>,
    life: Arc<Lifecycle>,
    phase: RoutePhase,
}

enum RoutePhase {
    Active,
    AwaitingCm {
        deadline: BoxFuture<'static, ()>,
        on_timeout: CloseReason,
    },
    // Defer publication until this turn's CQ and device faults are known.
    CmEnded(CloseReason),
    Draining,
}

impl<N> Route<N> {
    fn poll_request(&mut self, cx: &mut Context<'_>, shutdown: &AtomicU8) -> Poll<u8> {
        let local = self.life.request.load(Ordering::Acquire);
        if local == ABORT {
            return Poll::Ready(ABORT);
        }
        let request = shutdown.load(Ordering::Acquire).max(local);
        let reason = match &mut self.phase {
            _ if request == ABORT => CloseReason::LocalAbort,
            RoutePhase::Active | RoutePhase::Draining => return Poll::Ready(request),
            RoutePhase::CmEnded(reason) => *reason,
            RoutePhase::AwaitingCm {
                deadline,
                on_timeout,
            } => {
                std::task::ready!(deadline.as_mut().poll(cx));
                tracing::error!(
                    number = self.submitter.registry.qp_num(),
                    reason = ?on_timeout,
                    "timed out waiting for CM disconnect"
                );
                *on_timeout
            }
        };
        self.terminate(reason);
        Poll::Ready(ABORT)
    }

    fn terminate(&self, reason: CloseReason) {
        self.submitter.stop();
        self.life.request.store(ABORT, Ordering::Release);
        self.life.finish(reason);
    }

    fn quiesce(&self, cx: &mut Context<'_>, graceful: bool) -> Result<bool> {
        self.life
            .request
            .fetch_max(if graceful { GRACEFUL } else { ABORT }, Ordering::AcqRel);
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
        if !matches!(&self.submitter.qp, VerbsQp::Managed { retired, .. } if retired.get().is_some())
        {
            self.life.exports.fail_drain();
        }
    }
}

impl<R: Reactor> Drop for Progress<R> {
    fn drop(&mut self) {
        if self.events.lost_device() {
            self.fail_all(CloseReason::DeviceFailure);
            if let Some(shared) = self.queues.shared() {
                shared.device_removed();
            }
            for route in self.routes.values_mut() {
                if let Some(fd) = &mut route.fd {
                    fd.driver.device_removed();
                }
            }
        }
    }
}

impl<R: Reactor> Progress<R> {
    fn create(
        &mut self,
        pd: Arc<ProtectionDomain>,
        attr: QpInitAttr,
        owner: mpsc::UnboundedSender<Control>,
        cm: Connection<R::Notifier>,
    ) -> Result<Endpoint> {
        if self.shutdown.load(Ordering::Acquire) != RUNNING {
            return Err(Error::ConnectionFault("driver shutting down"));
        }
        if !self.ctx.ptr_eq(pd.context()) || attr.qp_type != QpType::Rc {
            return Err(Error::InvalidArg(
                "expected an RC QP on the driver's context".into(),
            ));
        }
        let (send_depth, recv_depth) = QueueDepths {
            send: attr.max_send_wr,
            recv: attr.max_recv_wr,
        }
        .cq_depths()?;
        let mut fd = None;
        let mut cq_faults = None;
        let driver = match self.queues.shared() {
            Some(driver) => driver,
            None => {
                let pair =
                    FdCompletion::new(self.ctx.clone(), send_depth, recv_depth, &self.reactor)?;
                cq_faults = Some(self.events.watch_cqs(pair.driver.cqs()));
                &mut fd.insert(Box::new(pair)).driver
            }
        };
        let (send, recv) = driver.cqs();
        let qp = cm.create_qp(&pd, &attr, send, recv)?;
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
            peer_addr: cm.peer_addr(),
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
                phase: RoutePhase::Active,
            },
        );
        Ok(endpoint)
    }

    fn control(&mut self, cx: &mut Context<'_>, message: Control) {
        let running = self.shutdown.load(Ordering::Acquire) == RUNNING;
        match message {
            #[cfg(test)]
            Control::Create { pd, setup } => {
                if !setup.reply.is_canceled() {
                    let _ = setup.reply.send(
                        self.create(pd, setup.attr, setup.owner, Connection::Raw)
                            .map(|endpoint| PreparedQueuePair(endpoint, None)),
                    );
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
                handshake,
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
                    if route.cm.establish(&handshake, reply).is_err() {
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
                    ready.push((setup, result.map(|()| resolve.into_connection()), None));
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
                let setup = listener.pending.take().unwrap();
                match result {
                    Ok(None) => {
                        let _ = setup
                            .reply
                            .send(Err(Error::ListenerClosed("device removed")));
                        return false;
                    }
                    Ok(Some((cm, request))) => ready.push((setup, Ok(cm), Some(request))),
                    Err(error) => ready.push((setup, Err(error), None)),
                }
            }
            // One request per listener per turn. Register for the next waiter.
            cx.waker().wake_by_ref();
            true
        });
        if ready.len() == SETUP_BUDGET {
            cx.waker().wake_by_ref();
        }
        for (setup, connection, request) in ready {
            if !setup.reply.is_canceled() {
                let result = connection
                    .and_then(|cm| self.create(self.ctx.alloc_pd()?, setup.attr, setup.owner, cm))
                    .map(|endpoint| PreparedQueuePair(endpoint, request));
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
        // Process removal before touching a possibly dead CQ. All routes on
        // this driver use the same pinned verbs context.
        for route in self.routes.values_mut() {
            if let Some(reason) = route.cm.poll(cx, &route.submitter) {
                if reason == CloseReason::DeviceFailure {
                    self.events.device_removed();
                    return Poll::Ready(Err(Error::ConnectionFault("CM device removed")));
                }
                if !matches!(route.phase, RoutePhase::Draining) {
                    route.submitter.stop();
                    route.phase = RoutePhase::CmEnded(reason);
                }
                self.queues.recheck(route);
            }
            // A QP fault can generate software flushes on the shared pair.
            // Defer publishing the cause until device and shared CQ checks finish.
            if let Queues::SharedFd(fd) = &mut self.queues
                && route.qp_fault.failed()
            {
                fd.recheck();
            }
        }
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
        let fail_qp = |number, error| {
            let route = self.routes.get(&number).ok_or(error)?;
            route.terminate(CloseReason::QpFailure);
            Ok(())
        };
        let reaped = match &mut self.queues {
            Queues::Dedicated => Ok(0),
            Queues::SharedFd(fd) => fd.poll_progress(cx, fail_qp),
            Queues::BusyPoll(driver) => driver.sweep_with(fail_qp),
        }
        .inspect_err(|_| self.fail_all(CloseReason::CqFailure))?;
        more |= reaped != 0;
        let mut retired = Vec::new();
        let mut closing = Vec::new();
        for (&number, route) in &mut self.routes {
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
            if !cq_failed && let Some(fd) = &mut route.fd {
                let mut qp_failed = false;
                let result = fd.poll_progress(cx, |_, _| {
                    qp_failed = true;
                    Ok(())
                });
                match result {
                    Ok(count) => {
                        more |= count != 0;
                        if qp_failed {
                            route.terminate(CloseReason::QpFailure);
                        }
                    }
                    Err(error) => {
                        tracing::error!(number, %error, "dedicated CQ progress failed");
                        cq_failed = true;
                        more = true;
                    }
                }
            }
            if cq_failed {
                // A dedicated CQ is unusable. Dropping its driver quarantines
                // unresolved work without taking down other FD routes.
                route.terminate(CloseReason::CqFailure);
                self.quarantined |= !route.submitter.registry.drained();
                retired.push(number);
                continue;
            }
            if let Some(pool) = &mut route.receives
                && let Err(error) = pool.collect()
            {
                tracing::error!(number, %error, "managed receive failed");
                pool.fail(error);
                route.receives = None;
                route.terminate(CloseReason::QpFailure);
            }
            if route.submitter.flushed() && matches!(route.phase, RoutePhase::Active) {
                // Dispatch stopped admission. Wait for CM regardless of which CQ flushed first.
                if route.cm.established() {
                    route.phase = RoutePhase::AwaitingCm {
                        deadline: Box::pin(self.reactor.sleep(self.disconnect_timeout)),
                        on_timeout: CloseReason::QpFailure,
                    };
                } else {
                    route.terminate(CloseReason::QpFailure);
                }
            }
            let Poll::Ready(request) = route.poll_request(cx, &self.shutdown) else {
                continue;
            };
            let graceful = request == GRACEFUL;
            let draining = matches!(route.phase, RoutePhase::Draining);
            let quiesced = if request == RUNNING || draining {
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
            let replenish = request == RUNNING || (graceful && !quiesced && !draining);
            if replenish
                && let Some(pool) = &mut route.receives
                && let Err(error) = pool.refill(cx, &route.submitter)
            {
                tracing::error!(number, %error, "managed receive repost failed");
                pool.fail(error);
                route.receives = None;
                route.terminate(CloseReason::QpFailure);
                more = true;
                continue;
            }
            if quiesced || draining {
                closing.push((number, route, graceful));
            }
        }

        // Finish this turn's reposts before disconnecting any local peer.
        // SIW can flush the peer RQ during disconnect, then accept a late
        // userspace repost that will never receive a flush completion.
        let mut uncertain = 0;
        for (number, route, graceful) in closing {
            let registry = &route.submitter.registry;
            let draining = matches!(route.phase, RoutePhase::Draining);
            if !draining {
                // Keep managed tickets through retirement. A successful
                // receive can still be behind another QP's batch on the CQ.
                match route.cm.disconnect(graceful) {
                    Ok(true) => {
                        route.phase = RoutePhase::AwaitingCm {
                            deadline: Box::pin(self.reactor.sleep(self.disconnect_timeout)),
                            on_timeout: CloseReason::CmFailure,
                        };
                        more = true;
                        continue;
                    }
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(number, %error, "CM disconnect failed");
                        route.terminate(CloseReason::CmFailure);
                    }
                }
                route.life.finish(CloseReason::LocalClose);
            }
            if registry.drained() {
                let driver = match &mut route.fd {
                    Some(fd) => &mut fd.driver,
                    None => self.queues.shared().expect("missing shared CQ pair"),
                };
                driver.retire(number)?;
                if let Err(error) = route.life.retire_exports(&route.submitter.qp) {
                    tracing::error!(number, %error, "cannot stop remote access");
                    self.quarantined = true;
                }
                retired.push(number);
            } else if draining && shutdown != RUNNING && registry.only_uncertain() {
                // ERR cannot flush a WR the provider never accepted. Continue
                // routing late completions while other QPs finish draining.
                uncertain += 1;
            } else if !draining {
                if let Err(error) = route.submitter.qp.to_error() {
                    tracing::error!(number, %error, "quarantining QP after failed ERR transition");
                    route.terminate(CloseReason::QpFailure);
                    self.quarantined = true;
                    retired.push(number);
                    continue;
                }
                route.phase = RoutePhase::Draining;
                self.queues.recheck(route);
                more = true;
            }
        }
        for number in retired {
            self.routes.remove(&number);
        }
        if shutdown != RUNNING
            && self.routes.len() == uncertain
            && (uncertain == 0 || shutdown == GRACEFUL || self.expired)
        {
            if self.quarantined || uncertain != 0 {
                return Poll::Ready(Err(Error::ConnectionFault(
                    "unresolved operations quarantined during shutdown",
                )));
            }
            return Poll::Ready(Ok(()));
        }
        if shutdown == ABORT {
            // Recheck even parked FDs at expiry. Keep taking bounded turns
            // while draining already available batches or starting flushes.
            if self.expired && !more {
                return Poll::Ready(Err(Error::Timeout("driver abort drain")));
            }
            if !self.expired {
                let timer = self
                    .abort_timer
                    .get_or_insert_with(|| Box::pin(self.reactor.sleep(self.abort_timeout)));
                self.expired = timer.as_mut().poll(cx).is_ready();
            }
            if self.expired {
                for route in self.routes.values_mut() {
                    self.queues.recheck(route);
                }
                more = true;
            }
        }
        // Busy polling self-wakes even when the final sweep found no work.
        if more || matches!(self.queues, Queues::BusyPoll(_)) {
            cx.waker().wake_by_ref();
        }
        Poll::Pending
    }
}

#[cfg(test)]
pub(super) mod tests {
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

    // A simulated removal affects every driver on the same librdmacm context.
    #[cfg(feature = "tokio")]
    pub(in crate::v3) static CM_REMOVAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[cfg(feature = "tokio")]
    include!("../../tests/support/port_retry.rs");

    #[cfg(feature = "tokio")]
    pub(in crate::v3) async fn listen_ephemeral(
        handle: &DriverHandle,
        ip: std::net::IpAddr,
    ) -> Listener {
        retry_addr_in_use("CM listen", || handle.listen(SocketAddr::new(ip, 0)))
            .await
            .expect("CM listener bind failed")
    }

    #[cfg(feature = "tokio")]
    pub(in crate::v3) fn cm_fixture(
        device: &device::Context,
    ) -> (Arc<device::Context>, SocketAddr) {
        let ctx = crate::cm::RdmaCmDeviceList::new()
            .unwrap()
            .context_by_name(device.device_name().unwrap())
            .unwrap();
        let socket = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        socket.connect("8.8.8.8:80").unwrap();
        (ctx, socket.local_addr().unwrap())
    }

    #[cfg(feature = "tokio")]
    #[test_log::test(tokio::test(flavor = "current_thread"))]
    async fn managed_disconnect_stops_admission_and_waits_for_a_cause() {
        use crate::v3::{RdmaBuf, RegisteredBuf, TokioReactor, op};

        let device = require_rdma_device!(rxe);
        let _guard = CM_REMOVAL.lock().await;
        let (ctx, addr) = cm_fixture(&device);
        for mode in CompletionMode::TEST_MODES {
            for expected in [
                CloseReason::PeerDisconnected,
                CloseReason::QpFailure,
                CloseReason::CmFailure,
                CloseReason::LocalAbort,
                CloseReason::DeviceFailure,
            ] {
                tokio::time::timeout(Duration::from_secs(5), async {
                    let expect_timeout =
                        matches!(expected, CloseReason::QpFailure | CloseReason::CmFailure);
                    let timeout = if expect_timeout {
                        Duration::from_millis(50)
                    } else {
                        Duration::from_secs(5)
                    };
                    let (handle, mut state) = RdmaDriver::builder()
                        .reactor(TokioReactor)
                        .completion_mode(mode)
                        .disconnect_timeout(timeout)
                        .build_progress(ctx.clone())
                        .unwrap();
                    let setup = async {
                        let listener = handle.listen(SocketAddr::new(addr.ip(), 0)).await.unwrap();
                        let config = PoolConfig {
                            buffer_size: 8,
                            buffer_count: 2,
                        };
                        let (sender, receiver) = tokio::try_join!(
                            handle.connect(listener.local_addr()),
                            listener.accept_with(ConnectionOptions::default().receive_pool(config))
                        )
                        .unwrap();
                        let data = RegisteredBuf::register(sender.pd(), vec![42]).unwrap();
                        sender.send(data).await.0.unwrap();
                        (sender, receiver)
                    };
                    let (sender, receiver) = tokio::select! {
                        exit = poll_fn(|cx| state.poll(cx)) => panic!("setup: {exit:?}"),
                        pair = setup => pair,
                    };

                    let started = tokio::time::Instant::now();
                    let number = *state
                        .routes
                        .iter()
                        .find(|(_, r)| r.receives.is_some())
                        .unwrap()
                        .0;
                    if expected == CloseReason::CmFailure {
                        assert!(receiver.close().now_or_never().is_none());
                    } else {
                        // Flush real posted receives without a CM disconnect.
                        let route = state.routes.get_mut(&number).unwrap();
                        route.submitter.qp.to_error().unwrap();
                        state.queues.recheck(route);
                    }
                    poll_fn(|cx| {
                        assert!(state.poll(cx).is_pending());
                        assert_eq!(receiver.close_reason(), None);
                        if matches!(state.routes[&number].phase, RoutePhase::AwaitingCm { .. }) {
                            Poll::Ready(())
                        } else {
                            Poll::Pending
                        }
                    })
                    .await;
                    let buf = RegisteredBuf::register(receiver.pd(), vec![0]).unwrap();
                    assert!(matches!(
                        receiver.try_submit(op::Send::new(buf)),
                        Err(crate::v3::PostError::Rejected(..))
                    ));
                    assert!(receiver.closed().now_or_never().is_none());
                    // Withhold the local disconnect event until the deadline.
                    let _withheld = (expected == CloseReason::CmFailure).then(|| {
                        std::mem::replace(
                            &mut state.routes.get_mut(&number).unwrap().cm,
                            Connection::Raw,
                        )
                    });
                    match expected {
                        CloseReason::PeerDisconnected => {
                            assert!(sender.close().now_or_never().is_none())
                        }
                        CloseReason::LocalAbort => handle.abort(),
                        CloseReason::DeviceFailure => state.events.device_removed(),
                        CloseReason::QpFailure | CloseReason::CmFailure => {}
                        _ => unreachable!(),
                    }
                    tokio::select! {
                        exit = poll_fn(|cx| state.poll(cx)) => {
                            assert_eq!(exit.is_err(), expected == CloseReason::DeviceFailure);
                        }
                        reason = receiver.closed() => {
                            assert_eq!(reason, expected);
                            handle.abort();
                            poll_fn(|cx| state.poll(cx)).await.unwrap();
                        }
                    }
                    drop(state);
                    assert_eq!(receiver.close_reason(), Some(expected));
                    if expect_timeout {
                        assert!(started.elapsed() >= timeout);
                    }
                    assert_eq!(receiver.recv().await.unwrap().as_slice(), &[42]);
                    assert!(receiver.recv().await.is_err());
                })
                .await
                .unwrap_or_else(|_| panic!("{mode:?} {expected:?} reconciliation timed out"));
            }
        }
    }

    #[test_log::test]
    fn shutdown_reports_an_unconfirmed_post_without_a_cqe() {
        use crate::v3::op::tests::Probe;
        use crate::wc::WorkCompletion;

        let ctx = require_rdma_device!(rxe);
        for mode in CompletionMode::TEST_MODES {
            let (handle, mut state) = RdmaDriver::builder()
                .reactor(TestReactor)
                .completion_mode(mode)
                .build_progress(ctx.clone())
                .unwrap();
            let endpoint = state
                .create(
                    ctx.alloc_pd().unwrap(),
                    QpInitAttr::default(),
                    handle.tx.clone(),
                    Connection::Raw,
                )
                .unwrap();
            let qp = endpoint.submitter.upgrade().unwrap();
            let VerbsQp::Raw(raw) = &qp.qp else {
                panic!("expected raw QP")
            };
            raw.to_init(1, 0, 0).unwrap();
            let input = Arc::new(());
            let posting = qp.registry.try_register(Probe(input.clone())).unwrap();
            let mut wc = WorkCompletion::default();
            wc.inner.qp_num = qp.registry.qp_num();
            wc.inner.wr_id = posting.wr_id();
            posting.uncertain().unwrap();
            endpoint.abort_with(CloseReason::QpFailure);
            handle.abort();

            let mut cx = Context::from_waker(Waker::noop());
            assert!(state.poll(&mut cx).is_pending());
            assert!(matches!(
                state.poll(&mut cx),
                Poll::Ready(Err(Error::ConnectionFault(_)))
            ));
            assert!(!qp.registry.drained());
            assert_eq!(Arc::strong_count(&input), 2);
            // No DMA was issued for this probe. Resolve the simulated post
            // before dropping the driver so the test need not leak a real QP.
            qp.dispatch(Direction::Send, wc).unwrap();
            assert_eq!(Arc::strong_count(&input), 1);
        }
    }

    #[cfg(feature = "tokio")]
    #[test_log::test(tokio::test(flavor = "current_thread"))]
    async fn abort_deadline_wakes_a_stalled_drain_without_releasing_the_input() {
        use crate::v3::{TokioReactor, op::tests::Probe};
        use crate::wc::WorkCompletion;

        let ctx = require_rdma_device!(rxe);
        for mode in CompletionMode::TEST_MODES {
            let timeout = Duration::from_millis(10);
            let (handle, mut state) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .completion_mode(mode)
                .abort_timeout(timeout)
                .build_progress(ctx.clone())
                .unwrap();
            let endpoint = state
                .create(
                    ctx.alloc_pd().unwrap(),
                    QpInitAttr::default(),
                    handle.tx.clone(),
                    Connection::Raw,
                )
                .unwrap();
            let qp = endpoint.submitter.upgrade().unwrap();
            let VerbsQp::Raw(raw) = &qp.qp else {
                panic!("expected raw QP")
            };
            raw.to_init(1, 0, 0).unwrap();
            let input = Arc::new(());
            let posting = qp.registry.try_register(Probe(input.clone())).unwrap();
            let mut wc = WorkCompletion::default();
            wc.inner.qp_num = qp.registry.qp_num();
            wc.inner.wr_id = posting.wr_id();
            drop(posting.posted().unwrap());

            handle.abort();
            let start = tokio::time::Instant::now();
            let result = tokio::time::timeout(Duration::from_secs(2), poll_fn(|cx| state.poll(cx)))
                .await
                .unwrap();
            assert!(matches!(result, Err(Error::Timeout("driver abort drain"))));
            assert!(start.elapsed() >= timeout);
            assert_eq!(qp.registry.unresolved(), 1);
            assert_eq!(Arc::strong_count(&input), 2);
            // No real WR was issued. Retire the probe before dropping the real QP.
            qp.dispatch(Direction::Send, wc).unwrap();
            assert_eq!(Arc::strong_count(&input), 1);
        }
    }

    #[cfg(feature = "tokio")]
    #[test_log::test(tokio::test(flavor = "current_thread"))]
    async fn export_release_waits_for_last_cm_qp_owner() {
        use crate::v3::{RemoteAccess, TokioReactor};

        let device = require_rdma_device!(rxe);
        let _guard = CM_REMOVAL.lock().await;
        let (ctx, addr) = cm_fixture(&device);
        tokio::time::timeout(Duration::from_secs(5), async {
            let (handle, driver) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .build(ctx)
                .unwrap();
            let progress = tokio::spawn(driver.run());
            let listener = handle.listen(SocketAddr::new(addr.ip(), 0)).await.unwrap();
            let prepared = handle
                .prepare_connect(listener.local_addr(), QueueDepths::default())
                .await
                .unwrap();
            // Simulate a posting thread that still holds a strong reference
            // after its WR retired and the driver removed the route.
            let last = prepared.0.submitter.upgrade().unwrap();
            let (owner, peer) = tokio::try_join!(prepared.establish(), listener.accept()).unwrap();
            let grant = owner
                .export(vec![42], RemoteAccess::Write)
                .unwrap()
                .publish()
                .unwrap();
            owner.close().await.unwrap();
            peer.closed().await;
            handle.shutdown();
            progress.await.unwrap().unwrap();
            assert!(grant.reclaim().now_or_never().is_none());
            drop(last);
            assert_eq!(grant.reclaim().await.unwrap(), [42]);
        })
        .await
        .unwrap();
    }

    #[cfg(feature = "tokio")]
    #[test_log::test(tokio::test(flavor = "current_thread"))]
    async fn removed_device_releases_cm_id_without_returning_unresolved_inputs() {
        use crate::v3::{TokioReactor, op::tests::Probe};
        use crate::wc::WorkCompletion;

        let device = require_rdma_device!(rxe);
        let _guard = CM_REMOVAL.lock().await;
        let (ctx, addr) = cm_fixture(&device);
        let (handle, mut state) = RdmaDriver::builder()
            .reactor(TokioReactor)
            .build_progress(ctx)
            .unwrap();
        let prepared = tokio::select! {
            exit = poll_fn(|cx| state.poll(cx)) => panic!("premature driver exit: {exit:?}"),
            result = handle.prepare_connect(addr, QueueDepths::default()) => result.unwrap(),
            _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => panic!("route setup timed out"),
        };
        let target = &prepared.0.submitter;
        let qp = target.upgrade().unwrap();
        let VerbsQp::Managed { _owner, .. } = &qp.qp else {
            panic!("expected CM QP")
        };
        let id = Arc::downgrade(_owner);
        let registry = qp.registry.clone();
        drop(qp);

        // Simulate a full SQ and a waiter that is not scheduled again until
        // after removal. The waiter must not pin the CM resources.
        let input = Arc::new(());
        let mut completions = Vec::new();
        for _ in 0..registry.depth(Direction::Send) {
            let posting = registry.try_register(Probe(input.clone())).unwrap();
            let mut wc = WorkCompletion::default();
            wc.inner.qp_num = registry.qp_num();
            wc.inner.wr_id = posting.wr_id();
            completions.push(wc);
            drop(posting.posted().unwrap());
        }
        let mut waiting = Box::pin(Submitter::post(target, Probe(Arc::new(()))));
        assert!(waiting.as_mut().now_or_never().is_none());
        state.events.device_removed();
        assert!(poll_fn(|cx| state.poll(cx)).await.is_err());
        drop(state);
        assert!(id.upgrade().is_none());
        assert_eq!(prepared.0.life.closed().await, CloseReason::DeviceFailure);
        assert_eq!(Arc::strong_count(&input), completions.len() + 1);
        assert!(matches!(
            waiting.await,
            Err(crate::v3::PostError::Rejected(..))
        ));
        for wc in completions {
            registry.dispatch(Direction::Send, wc).unwrap();
        }
        assert_eq!(Arc::strong_count(&input), 1);
    }

    #[test]
    fn shared_fd_preset_respects_device_capacity() {
        assert_eq!(shared_fd_depth(512).unwrap(), 512);
        assert_eq!(shared_fd_depth(32767).unwrap(), 4096);
        assert!(shared_fd_depth(0).is_err());
        assert!(shared_fd_depth(-1).is_err());
    }

    #[test_log::test]
    fn shared_fd_rejects_invalid_budgets() {
        let ctx = require_rdma_device!();
        for depths in [
            QueueDepths { send: 0, recv: 1 },
            QueueDepths {
                send: 1,
                recv: u32::MAX,
            },
        ] {
            assert!(matches!(
                RdmaDriver::builder()
                    .reactor(TestReactor)
                    .completion_mode(CompletionMode::SharedFdSized(depths))
                    .build(ctx.clone()),
                Err(Error::InvalidArg(_))
            ));
        }
    }

    #[test_log::test]
    fn shared_fd_reuses_both_reservations_only_after_retirement() {
        let ctx = require_rdma_device!(rxe);
        let (handle, mut state) = RdmaDriver::builder()
            .reactor(TestReactor)
            .completion_mode(CompletionMode::SharedFdSized(QueueDepths {
                send: 5,
                recv: 9,
            }))
            .build_progress(ctx.clone())
            .unwrap();
        let pd = ctx.alloc_pd().unwrap();
        let create = |state: &mut Progress<TestReactor>, send, recv| {
            let attr = QueueDepths { send, recv }.attributes().unwrap();
            state.create(pd.clone(), attr, handle.tx.clone(), Connection::Raw)
        };
        let first = create(&mut state, 3, 4).unwrap();
        assert!(matches!(create(&mut state, 3, 1), Err(Error::WouldBlock)));
        assert!(matches!(create(&mut state, 1, 6), Err(Error::WouldBlock)));
        let second = create(&mut state, 2, 5).unwrap();
        drop(first);
        assert!(matches!(create(&mut state, 1, 1), Err(Error::WouldBlock)));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(state.poll(&mut cx).is_pending());
        let replacement = create(&mut state, 3, 4).unwrap();
        assert!(matches!(create(&mut state, 1, 1), Err(Error::WouldBlock)));
        drop((second, replacement));
        handle.shutdown();
        assert!(matches!(state.poll(&mut cx), Poll::Ready(Ok(()))));
    }

    #[test_log::test]
    fn idle_driver_parks_or_yields_and_control_wakes_it() {
        let ctx = require_rdma_device!();
        for mode in CompletionMode::TEST_MODES {
            let (handle, driver) = RdmaDriver::builder()
                .reactor(TestReactor)
                .completion_mode(mode)
                .build(ctx.clone())
                .unwrap();
            let signal = Arc::new(Signal::default());
            let waker = Waker::from(signal.clone());
            let mut cx = Context::from_waker(&waker);
            let mut run = std::pin::pin!(driver.run());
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
        for mode in CompletionMode::TEST_MODES {
            tokio::time::timeout(Duration::from_secs(5), async {
                let (handle, driver) = RdmaDriver::builder()
                    .reactor(crate::v3::TokioReactor)
                    .completion_mode(mode)
                    .build(ctx.clone())
                    .unwrap();
                let progress = tokio::spawn(driver.run());
                let listener =
                    listen_ephemeral(&handle, std::net::Ipv4Addr::UNSPECIFIED.into()).await;
                assert_ne!(listener.local_addr().port(), 0);
                let mut cancelled = Box::pin(listener.accept());
                assert!(cancelled.as_mut().now_or_never().is_none());
                tokio::task::yield_now().await;
                drop(cancelled);
                let mut waiting = Box::pin(listener.accept());
                assert!(waiting.as_mut().now_or_never().is_none());
                tokio::task::yield_now().await;
                handle.shutdown();
                assert!(matches!(waiting.await, Err(Error::ListenerClosed(_))));
                progress.await.unwrap().unwrap();
                assert!(matches!(
                    listener.accept().await,
                    Err(Error::ListenerClosed(_))
                ));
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
        for mode in CompletionMode::TEST_MODES {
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
