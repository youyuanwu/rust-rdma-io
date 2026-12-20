//! Private CM channels. Only the progress task reads events or changes CM state.

use std::net::SocketAddr;
use std::os::fd::BorrowedFd;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};

use futures::channel::oneshot;

use super::post::Submitter;
use super::{CloseReason, FdNotifier, Reactor, provider};
use crate::cm::{
    CmEventType as Event, CmId, CmQueuePair, ConnParam, EventChannel, PortSpace, RdmaCmDeviceList,
};
use crate::cq::CompletionQueue;
use crate::device;
use crate::pd::ProtectionDomain;
use crate::qp::QpInitAttr;
use crate::{Error, Result};

// Field order matters: destroy the QP before its ID, and the ID before its
// channel. Active posters retain this chain even during device removal.
pub(super) struct Id {
    id: CmId,
    channel: EventChannel,
}

pub(super) enum VerbsQp {
    #[cfg(test)]
    Raw(crate::qp::QueuePair),
    Managed {
        qp: CmQueuePair,
        retired: OnceLock<super::remote::RetiredQp>,
        _owner: Arc<Id>,
    },
}

impl VerbsQp {
    pub(super) fn as_raw(&self) -> *mut rdma_io_sys::ibv_qp {
        match self {
            #[cfg(test)]
            Self::Raw(qp) => qp.as_raw(),
            Self::Managed { qp, .. } => qp.as_raw(),
        }
    }

    pub(super) fn qp_num(&self) -> u32 {
        match self {
            #[cfg(test)]
            Self::Raw(qp) => qp.qp_num(),
            Self::Managed { qp, .. } => qp.qp_num(),
        }
    }

    pub(super) fn pd(&self) -> &ProtectionDomain {
        match self {
            #[cfg(test)]
            Self::Raw(qp) => &qp._pd,
            Self::Managed { qp, .. } => &qp._pd,
        }
    }

    fn read_limit(&self, id: &CmId) -> Result<u8> {
        provider::for_context(self.pd().context()).query_read_depth(self, id)
    }

    pub(super) fn cqs(&self) -> (&Arc<CompletionQueue>, &Arc<CompletionQueue>) {
        match self {
            #[cfg(test)]
            Self::Raw(qp) => (&qp._send_cq, &qp._recv_cq),
            Self::Managed { qp, .. } => (
                qp._send_cq.as_ref().expect("explicit send CQ"),
                qp._recv_cq.as_ref().expect("explicit receive CQ"),
            ),
        }
    }

    pub(super) fn to_error(&self) -> Result<()> {
        match self {
            #[cfg(test)]
            Self::Raw(qp) => qp.to_error(),
            Self::Managed { qp, .. } => qp.to_error(),
        }
    }

    pub(super) fn stop_responder(&self, state: rdma_io_sys::ibv_qp_state) -> Result<()> {
        use rdma_io_sys::*;
        // Always issue the transition, even if userspace already caches ERR.
        let mut attr = ibv_qp_attr {
            qp_state: state,
            ..Default::default()
        };
        // SAFETY: the route still owns the QP and all local WRs retired.
        let ret = unsafe { ibv_modify_qp(self.as_raw(), &mut attr, IBV_QP_STATE as i32) };
        if ret != 0 {
            return Err(std::io::Error::from_raw_os_error(ret.saturating_abs()).into());
        }
        provider::verify_transition(self, state)
    }
}

pub(super) struct Source<N> {
    notifier: N,
    owner: Arc<Id>,
}

struct Notification {
    kind: Event,
    status: i32,
    child: Option<CmId>,
}

impl Notification {
    fn check(&self, expected: Event) -> Result<()> {
        if self.kind != expected || self.status != 0 {
            return Err(Error::Verbs(std::io::Error::other(format!(
                "RDMA CM {:?} with status {} (expected {expected:?})",
                self.kind, self.status
            ))));
        }
        Ok(())
    }
}

impl<N: FdNotifier> Source<N> {
    fn open(reactor: &impl Reactor<Notifier = N>, child: Option<CmId>) -> Result<Self> {
        let channel = EventChannel::new()?;
        channel.set_nonblocking()?;
        // SAFETY: channel owns the descriptor through registration.
        let notifier = reactor.register(unsafe { BorrowedFd::borrow_raw(channel.fd()) })?;
        let id = match child {
            Some(child) => {
                // No other reader and no unacknowledged request during migration.
                child.migrate(&channel)?;
                child
            }
            None => CmId::new(&channel, PortSpace::Tcp)?,
        };
        Ok(Self {
            notifier,
            owner: Arc::new(Id { id, channel }),
        })
    }

    fn poll_event(&mut self, cx: &mut Context<'_>) -> Poll<Result<Notification>> {
        let owner = &self.owner;
        self.notifier.poll_read(cx, || {
            let event = owner.channel.try_get_event()?;
            let kind = event.event_type();
            let status = event.status();
            let id = event.cm_id_raw();
            let request = kind == Event::ConnectRequest;
            let matches = if request {
                event.listen_id_raw() == owner.id.as_raw()
                    && !id.is_null()
                    && id != owner.id.as_raw()
            } else {
                id == owner.id.as_raw()
            };
            event.ack_checked()?;
            if !matches {
                return Err(Error::ConnectionFault(
                    "unexpected ID on private CM channel",
                ));
            }
            // SAFETY: CONNECT_REQUEST transfers a distinct live child ID to
            // this sole reader. The listener stays alive until migration.
            let child = request.then(|| unsafe { CmId::from_raw(id, true) });
            Ok(Notification {
                kind,
                status,
                child,
            })
        })
    }

    pub(super) fn listen(
        reactor: &impl Reactor<Notifier = N>,
        addr: SocketAddr,
    ) -> Result<(Self, SocketAddr)> {
        let source = Self::open(reactor, None)?;
        source.owner.id.listen(&addr, 128)?;
        let addr = source
            .owner
            .id
            .local_addr()
            .ok_or(Error::ConnectionFault("CM listener has no local address"))?;
        Ok((source, addr))
    }

    pub(super) fn poll_request(
        &mut self,
        cx: &mut Context<'_>,
        reactor: &impl Reactor<Notifier = N>,
    ) -> Poll<Result<Option<Connection<N>>>> {
        let event = std::task::ready!(self.poll_event(cx))?;
        if event.kind == Event::DeviceRemoval {
            return Poll::Ready(Ok(None));
        }
        event.check(Event::ConnectRequest)?;
        let child = event
            .child
            .ok_or(Error::ConnectionFault("missing child CM ID"))?;
        let source = Self::open(reactor, Some(child))?;
        Poll::Ready(Ok(Some(Connection::new(source, true))))
    }
}

pub(super) struct Resolving<N> {
    source: Source<N>,
    expected: Event,
}

/// Resolve a peer or concrete local address to the exact librdmacm context
/// for [`super::DriverBuilder::build`]. No connection or running driver is needed.
/// The returned context keeps its device list alive after the probe ID is dropped.
pub async fn resolve_context(
    reactor: &impl Reactor,
    addr: SocketAddr,
) -> Result<Arc<device::Context>> {
    let mut probe = Resolving::new(reactor, addr)?;
    std::future::poll_fn(|cx| probe.source.poll_event(cx))
        .await?
        .check(Event::AddrResolved)?;
    let id = &probe.source.owner.id;
    let name = id
        .device_name()
        .ok_or(Error::ConnectionFault("resolved CM address has no device"))?;
    let ctx = RdmaCmDeviceList::new()?.context_by_name(name)?;
    id.require_context(&ctx)?;
    Ok(ctx)
}

impl<N: FdNotifier> Resolving<N> {
    pub(super) fn new(reactor: &impl Reactor<Notifier = N>, addr: SocketAddr) -> Result<Self> {
        let source = Source::open(reactor, None)?;
        source.owner.id.resolve_addr(None, &addr, 2000)?;
        Ok(Self {
            source,
            expected: Event::AddrResolved,
        })
    }

    pub(super) fn poll(&mut self, cx: &mut Context<'_>, ctx: &device::Context) -> Poll<Result<()>> {
        if self.expected == Event::AddrResolved {
            std::task::ready!(self.source.poll_event(cx))?.check(Event::AddrResolved)?;
            self.source.owner.id.require_context(ctx)?;
            self.source.owner.id.resolve_route(2000)?;
            self.expected = Event::RouteResolved;
        }
        Poll::Ready(std::task::ready!(self.source.poll_event(cx))?.check(Event::RouteResolved))
    }

    pub(super) fn into_connection(self) -> Connection<N> {
        Connection::new(self.source, false)
    }
}

pub(super) enum Phase {
    Prepared { passive: bool },
    Establishing(oneshot::Sender<Result<()>>),
    Established,
    Disconnecting,
    PeerDisconnected,
    Terminal,
}

impl Phase {
    fn on_event(
        &mut self,
        event: Result<Notification>,
        established: impl FnOnce(),
    ) -> Option<CloseReason> {
        let phase = std::mem::replace(self, Phase::Terminal);
        let reason = match &event {
            Ok(e) if e.kind == Event::DeviceRemoval => CloseReason::DeviceFailure,
            Ok(e) if e.kind == Event::Disconnected && e.status == 0 => {
                if matches!(phase, Phase::Disconnecting) {
                    CloseReason::LocalClose
                } else {
                    *self = Phase::PeerDisconnected;
                    CloseReason::PeerDisconnected
                }
            }
            _ => CloseReason::CmFailure,
        };
        if let Phase::Establishing(reply) = phase {
            let result = event.and_then(|e| e.check(Event::Established));
            if result.is_ok() {
                *self = Phase::Established;
                established();
                let _ = reply.send(result);
                return None;
            }
            let _ = reply.send(result);
        } else if reason == CloseReason::CmFailure {
            match event {
                Ok(e) => tracing::error!(?e.kind, e.status, "unexpected CM event"),
                Err(error) => tracing::error!(%error, "CM read failed"),
            }
        }
        Some(reason)
    }
}

pub(super) enum Connection<N> {
    Managed {
        source: Source<N>,
        phase: Phase,
    },
    #[cfg(test)]
    Raw,
}

impl<N: FdNotifier> Connection<N> {
    pub(super) fn peer_addr(&self) -> Option<SocketAddr> {
        match self {
            Self::Managed { source, .. } => source.owner.id.peer_addr(),
            #[cfg(test)]
            Self::Raw => None,
        }
    }

    fn new(source: Source<N>, passive: bool) -> Self {
        Self::Managed {
            source,
            phase: Phase::Prepared { passive },
        }
    }

    pub(super) fn create_qp(
        &self,
        pd: &Arc<ProtectionDomain>,
        attr: &QpInitAttr,
        send: &Arc<CompletionQueue>,
        recv: &Arc<CompletionQueue>,
    ) -> Result<VerbsQp> {
        let owner = match self {
            Self::Managed { source, .. } => &source.owner,
            #[cfg(test)]
            Self::Raw => return pd.create_qp(send, recv, attr).map(VerbsQp::Raw),
        };
        owner.id.require_context(pd.context())?;
        let qp = owner
            .id
            .create_qp_with_cq(pd, attr, Some(send), Some(recv))?;
        pd.seal_qp_creation();
        Ok(VerbsQp::Managed {
            qp,
            retired: OnceLock::new(),
            _owner: owner.clone(),
        })
    }

    pub(super) fn establish(&mut self, reply: oneshot::Sender<Result<()>>) -> Result<()> {
        let Self::Managed {
            source,
            phase: phase @ Phase::Prepared { .. },
        } = self
        else {
            let _ = reply.send(Err(Error::ConnectionFault(
                "CM connection no longer prepared",
            )));
            return Err(Error::ConnectionFault("CM handshake failed"));
        };
        let id = &source.owner.id;
        let result = if matches!(phase, Phase::Prepared { passive: true }) {
            id.accept(&ConnParam::default())
        } else {
            id.connect(&ConnParam::default())
        };
        match result {
            Ok(()) => *phase = Phase::Establishing(reply),
            Err(error) => {
                let _ = reply.send(Err(error));
                *phase = Phase::Terminal;
                return Err(Error::ConnectionFault("CM handshake failed"));
            }
        }
        Ok(())
    }

    pub(super) fn poll(
        &mut self,
        cx: &mut Context<'_>,
        qp: &Submitter<VerbsQp>,
    ) -> Option<CloseReason> {
        let (source, phase) = match self {
            Self::Managed {
                phase: Phase::Terminal | Phase::PeerDisconnected,
                ..
            } => return None,
            Self::Managed { source, phase } => (source, phase),
            #[cfg(test)]
            Self::Raw => return None,
        };
        let Poll::Ready(event) = source.poll_event(cx) else {
            return None;
        };
        let reason = phase.on_event(event, || {
            qp.atomic_responder.store(
                provider::atomic_responder(&qp.qp),
                std::sync::atomic::Ordering::Release,
            );
            match qp.qp.read_limit(&source.owner.id) {
                Ok(limit) => qp.registry.set_read_limit(limit),
                Err(error) => {
                    tracing::warn!(%error, "cannot determine QP depth; disabling READ and atomic initiation")
                }
            }
        });
        if reason.is_none() {
            // Recheck for a disconnect already queued on this same edge.
            cx.waker().wake_by_ref();
        }
        reason
    }

    pub(super) fn established(&self) -> bool {
        matches!(
            self,
            Self::Managed {
                phase: Phase::Established,
                ..
            }
        )
    }

    /// Called only after posting has quiesced. Return true while waiting for
    /// a graceful disconnect event. Forced shutdown never waits for the peer.
    pub(super) fn disconnect(&mut self, graceful: bool) -> Result<bool> {
        let (id, phase) = match self {
            Self::Managed { source, phase } => (&source.owner.id, phase),
            #[cfg(test)]
            Self::Raw => return Ok(false),
        };
        match std::mem::replace(phase, Phase::Terminal) {
            Phase::Established => {
                id.disconnect()?;
                *phase = Phase::Disconnecting;
            }
            Phase::Disconnecting => *phase = Phase::Disconnecting,
            Phase::PeerDisconnected => {
                // The peer initiated disconnect. Complete our side as well.
                id.disconnect()?;
                return Ok(false);
            }
            Phase::Prepared { passive: true } => {
                id.reject(&[])?;
                return Ok(false);
            }
            Phase::Establishing(reply) => {
                let _ = reply.send(Err(Error::ConnectionFault("QP closed during CM handshake")));
                return Ok(false);
            }
            _ => return Ok(false),
        }

        Ok(graceful)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: Event, status: i32) -> Result<Notification> {
        Ok(Notification {
            kind,
            status,
            child: None,
        })
    }

    #[test]
    fn handshake_and_disconnect_are_distinct_transitions() {
        let (reply, mut established) = oneshot::channel();
        let mut phase = Phase::Establishing(reply);
        let mut initialized = false;
        assert_eq!(
            phase.on_event(event(Event::Established, 0), || initialized = true),
            None
        );
        assert!(initialized);
        assert!(matches!(established.try_recv(), Ok(Some(Ok(())))));
        assert_eq!(
            phase.on_event(event(Event::Disconnected, 0), || unreachable!()),
            Some(CloseReason::PeerDisconnected)
        );
        let mut local = Phase::Disconnecting;
        assert_eq!(
            local.on_event(event(Event::Disconnected, 0), || unreachable!()),
            Some(CloseReason::LocalClose)
        );
        assert!(matches!(local, Phase::Terminal));
    }

    #[test]
    fn failed_handshakes_do_not_publish_a_connected_qp() {
        for (kind, status, reason) in [
            (Event::Established, -libc::EPROTO, CloseReason::CmFailure),
            (Event::Rejected, 0, CloseReason::CmFailure),
            (Event::DeviceRemoval, 0, CloseReason::DeviceFailure),
        ] {
            let (reply, mut established) = oneshot::channel();
            let mut phase = Phase::Establishing(reply);
            assert_eq!(
                phase.on_event(event(kind, status), || unreachable!()),
                Some(reason)
            );
            assert!(matches!(established.try_recv(), Ok(Some(Err(_)))));
            assert!(matches!(phase, Phase::Terminal));
        }
    }
}
