//! Private CM channels. Only the progress task reads events or changes CM state.

use std::net::SocketAddr;
use std::os::fd::AsFd;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};

use futures::channel::oneshot;

use super::post::Submitter;
use super::{CloseReason, FdNotifier, Reactor, provider};
use crate::cm::{
    CmEventType as Event, CmHandshake, CmId, CmQueuePair, EventChannel, PortSpace, RcEvent,
    RdmaCmDeviceList,
};
use crate::cq::CompletionQueue;
use crate::device;
use crate::pd::ProtectionDomain;
use crate::qp::{QpHandle, QpId, QpInitAttr};
use crate::wr::QpState;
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
    pub(super) fn handle(&self) -> &QpHandle {
        match self {
            #[cfg(test)]
            Self::Raw(qp) => &qp.inner,
            Self::Managed { qp, .. } => &qp.qp,
        }
    }

    pub(super) fn id(&self) -> QpId {
        self.handle().id()
    }

    pub(super) fn qp_num(&self) -> u32 {
        self.handle().qp_num()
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
        self.handle().to_error()
    }

    pub(super) fn stop_responder(&self, state: QpState) -> Result<()> {
        // Always issue the transition, even if userspace already caches ERR.
        self.handle().set_state(state)?;
        provider::verify_transition(self, state.as_raw())
    }
}

pub(super) struct Source<N> {
    notifier: N,
    owner: Arc<Id>,
}

type Incoming<N> = (Connection<N>, CmHandshake);

impl RcEvent {
    fn unexpected(&self, expected: Event) -> Error {
        let (kind, status) = self.details();
        Error::Verbs(std::io::Error::other(format!(
            "RDMA CM {kind:?} with status {status} (expected {expected:?})"
        )))
    }

    fn check_resolution(self, expected: Event) -> Result<()> {
        match (&self, expected) {
            (Self::AddrResolved, Event::AddrResolved)
            | (Self::RouteResolved, Event::RouteResolved) => Ok(()),
            _ => Err(self.unexpected(expected)),
        }
    }
}

impl<N: FdNotifier> Source<N> {
    fn open(reactor: &impl Reactor<Notifier = N>, child: Option<CmId>) -> Result<Self> {
        let channel = EventChannel::new()?;
        channel.set_nonblocking()?;
        let notifier = reactor.register(channel.as_fd())?;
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

    fn poll_event(&mut self, cx: &mut Context<'_>) -> Poll<Result<RcEvent>> {
        let owner = &self.owner;
        self.notifier.poll_read(cx, || {
            owner.channel.try_get_event()?.into_rc_event(&owner.id)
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
    ) -> Poll<Result<Option<Incoming<N>>>> {
        match std::task::ready!(self.poll_event(cx))? {
            RcEvent::ConnectRequest { child, handshake } => {
                let source = Self::open(reactor, Some(child))?;
                Poll::Ready(Ok(Some((Connection::new(source, true), handshake))))
            }
            RcEvent::DeviceRemoval { .. } => Poll::Ready(Ok(None)),
            other => Poll::Ready(Err(other.unexpected(Event::ConnectRequest))),
        }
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
        .check_resolution(Event::AddrResolved)?;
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
            std::task::ready!(self.source.poll_event(cx))?.check_resolution(Event::AddrResolved)?;
            self.source.owner.id.require_context(ctx)?;
            self.source.owner.id.resolve_route(2000)?;
            self.expected = Event::RouteResolved;
        }
        Poll::Ready(
            std::task::ready!(self.source.poll_event(cx))?.check_resolution(Event::RouteResolved),
        )
    }

    pub(super) fn into_connection(self) -> Connection<N> {
        Connection::new(self.source, false)
    }
}

pub(super) enum Phase {
    Prepared { passive: bool },
    Establishing(oneshot::Sender<Result<CmHandshake>>),
    Established,
    Disconnecting,
    PeerDisconnected,
    Terminal,
}

impl Phase {
    fn on_event(
        &mut self,
        event: Result<RcEvent>,
        established: impl FnOnce(),
    ) -> Option<CloseReason> {
        let phase = std::mem::replace(self, Phase::Terminal);
        let reason = match &event {
            Ok(RcEvent::DeviceRemoval { .. }) => CloseReason::DeviceFailure,
            Ok(RcEvent::Disconnected) => {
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
            let error = match event {
                Ok(RcEvent::Established { handshake }) => {
                    *self = Phase::Established;
                    established();
                    let _ = reply.send(Ok(handshake));
                    return None;
                }
                Ok(other) => other.unexpected(Event::Established),
                Err(error) => error,
            };
            let _ = reply.send(Err(error));
        } else if reason == CloseReason::CmFailure {
            match event {
                Ok(e) => {
                    let (kind, status) = e.details();
                    tracing::error!(?kind, status, "unexpected CM event");
                }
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

    pub(super) fn establish(
        &mut self,
        handshake: &CmHandshake,
        reply: oneshot::Sender<Result<CmHandshake>>,
    ) -> Result<()> {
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
            id.accept_with(handshake)
        } else {
            id.connect_with(handshake)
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

    #[test]
    fn handshake_and_disconnect_are_distinct_transitions() {
        let (reply, mut established) = oneshot::channel();
        let mut phase = Phase::Establishing(reply);
        let mut initialized = false;
        let handshake = CmHandshake {
            private_data: b"response".to_vec(),
            ..Default::default()
        };
        let event = RcEvent::Established { handshake };
        assert_eq!(phase.on_event(Ok(event), || initialized = true), None);
        assert!(initialized);
        let response = established.try_recv().unwrap().unwrap().unwrap();
        assert_eq!(response.private_data, b"response");
        assert_eq!(
            phase.on_event(Ok(RcEvent::Disconnected), || unreachable!()),
            Some(CloseReason::PeerDisconnected)
        );
        let mut local = Phase::Disconnecting;
        assert_eq!(
            local.on_event(Ok(RcEvent::Disconnected), || unreachable!()),
            Some(CloseReason::LocalClose)
        );
        assert!(matches!(local, Phase::Terminal));
    }

    #[test]
    fn failed_handshakes_do_not_publish_a_connected_qp() {
        for (event, reason) in [
            (
                RcEvent::Failed {
                    kind: Event::Established,
                    status: -libc::EPROTO,
                },
                CloseReason::CmFailure,
            ),
            (
                RcEvent::Failed {
                    kind: Event::Rejected,
                    status: 0,
                },
                CloseReason::CmFailure,
            ),
            (
                RcEvent::DeviceRemoval { status: 0 },
                CloseReason::DeviceFailure,
            ),
        ] {
            let (reply, mut established) = oneshot::channel();
            let mut phase = Phase::Establishing(reply);
            assert_eq!(phase.on_event(Ok(event), || unreachable!()), Some(reason));
            assert!(matches!(established.try_recv(), Ok(Some(Err(_)))));
            assert!(matches!(phase, Phase::Terminal));
        }
    }
}
