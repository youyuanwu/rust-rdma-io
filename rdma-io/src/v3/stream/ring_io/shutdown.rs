//! FIN, optional DRAINED and the READY barrier preceding CM disconnect.

use std::pin::Pin;
use std::task::{Context, Poll, ready};

use super::{RingIo, Shared, Status, receive::Incoming};
use crate::v3::stream::ring::{READY, RingMarker, RingProtocol};
use crate::v3::stream::{StreamRole, post_error};
use crate::v3::{
    CloseReason, PostError, QueuePair, RdmaBuf, RdmaBufMut, RegisteredBuf, RegisteredSlice,
    RemoteRegion, Submitted, op,
};
use crate::{Error, Result};

enum Shutdown {
    Data,
    Fin(Submitted<op::Send<RegisteredBuf>>),
    FinSent,
    Drained(Submitted<op::Send<RegisteredBuf>>),
    DrainedSent,
    Probe(Submitted<op::Read<RegisteredSlice>>),
    Closing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PeerPhase {
    Data,
    Fin,
    Drained,
}

impl PeerPhase {
    fn advance(self, marker: RingMarker, local_fin_posted: bool) -> Result<Self> {
        match (self, marker) {
            (Self::Data, RingMarker::Fin) => Ok(Self::Fin),
            (Self::Fin, RingMarker::Drained) if local_fin_posted => Ok(Self::Drained),
            _ => Err(Error::ConnectionFault(
                "invalid or out-of-order ring marker",
            )),
        }
    }

    fn is_final(self, protocol: RingProtocol) -> bool {
        self == Self::Drained || (self == Self::Fin && protocol == RingProtocol::Read)
    }
}

pub(super) struct Barrier {
    role: StreamRole,
    remote_control: RemoteRegion,
    token: Option<RegisteredBuf>,
    shutdown: Shutdown,
    peer: PeerPhase,
}

impl Barrier {
    pub(super) fn new(
        role: StreamRole,
        remote_control: RemoteRegion,
        token: RegisteredBuf,
    ) -> Self {
        Self {
            role,
            remote_control,
            token: Some(token),
            shutdown: Shutdown::Data,
            peer: PeerPhase::Data,
        }
    }

    pub(super) fn peer_fin(&self) -> bool {
        self.peer != PeerPhase::Data
    }

    pub(super) fn peer_final(&self, protocol: RingProtocol) -> bool {
        self.peer.is_final(protocol)
    }

    pub(super) fn on_marker(&mut self, marker: RingMarker) -> Result<()> {
        self.peer = self
            .peer
            .advance(marker, !matches!(self.shutdown, Shutdown::Data))?;
        Ok(())
    }

    // Reuse the completed token RECV for both marker SENDs and the four-byte
    // finish READ. These operations never overlap one another.
    fn post_marker(
        &mut self,
        qp: &QueuePair,
        cx: &mut Context<'_>,
        marker: RingMarker,
    ) -> Result<()> {
        let mut slot = self.token.take().expect("idle control slot");
        slot.as_mut_slice()[0] = marker as u8;
        slot.set_len(1)?;
        match qp.try_submit(op::Send::new(slot)) {
            Ok(ticket) => {
                self.shutdown = match marker {
                    RingMarker::Fin => Shutdown::Fin(ticket),
                    RingMarker::Drained => Shutdown::Drained(ticket),
                };
            }
            Err(PostError::Rejected(Error::WouldBlock, op)) => self.token = Some(op.into_inner()),
            Err(error) => return Err(post_error(error)),
        }
        cx.waker().wake_by_ref();
        Ok(())
    }

    fn probe<T>(&mut self, shared: &Shared<T>, cx: &mut Context<'_>) -> Result<()> {
        let sample = self.token.take().expect("idle control slot").slice(..4);
        let ready_offset = shared.protocol.ready_offset();
        match shared
            .qp
            .try_submit(op::Read::new(sample, self.remote_control, ready_offset))
        {
            Ok(ticket) => self.shutdown = Shutdown::Probe(ticket),
            Err(PostError::Rejected(Error::WouldBlock, op)) => {
                self.token = Some(op.into_inner().into_inner());
            }
            Err(error) => return Err(post_error(error)),
        }
        cx.waker().wake_by_ref();
        Ok(())
    }

    fn poll<T>(
        &mut self,
        shared: &Shared<T>,
        cx: &mut Context<'_>,
        incoming: &Incoming,
        can_send_fin: bool,
        credits_drained: bool,
    ) -> Poll<Result<()>> {
        let qp = &shared.qp;
        match &mut self.shutdown {
            Shutdown::Data => {
                // A deferred credit can hide an already-dispatched premature
                // DRAINED. Check the FIFO behind it before accepting local FIN.
                if can_send_fin && !incoming.has_pending() {
                    self.post_marker(qp, cx, RingMarker::Fin)?;
                }
                return Poll::Pending;
            }
            Shutdown::Fin(ticket) => {
                let (result, slot) = ready!(Pin::new(ticket).poll(cx));
                result?;
                self.token = Some(slot);
                self.shutdown = Shutdown::FinSent;
                shared.state.lock().unwrap().fin_sent = true;
                shared.writer.wake();
            }
            Shutdown::Drained(ticket) => {
                let (result, slot) = ready!(Pin::new(ticket).poll(cx));
                result?;
                self.token = Some(slot);
                self.shutdown = Shutdown::DrainedSent;
            }
            Shutdown::Probe(ticket) => {
                let (result, sample) = ready!(Pin::new(ticket).poll(cx));
                result?;
                match u32::from_ne_bytes(sample.as_slice().try_into().expect("four-byte READ")) {
                    0 => {
                        self.token = Some(sample.into_inner());
                        self.shutdown = if shared.protocol == RingProtocol::Credit {
                            Shutdown::DrainedSent
                        } else {
                            Shutdown::FinSent
                        };
                        cx.waker().wake_by_ref();
                    }
                    READY => {
                        if qp.is_closing() {
                            return Poll::Ready(Err(Error::ConnectionFault(
                                "disconnect before READY",
                            )));
                        }
                        self.shutdown = Shutdown::Closing;
                        qp.request_close();
                    }
                    _ => {
                        return Poll::Ready(Err(Error::ConnectionFault(
                            "invalid ring finish word",
                        )));
                    }
                }
                return Poll::Pending;
            }
            Shutdown::FinSent | Shutdown::DrainedSent => {}
            Shutdown::Closing => unreachable!(),
        }
        if !self.peer_fin() || !credits_drained || incoming.has_deferred() {
            return Poll::Pending;
        }
        if shared.protocol == RingProtocol::Credit {
            if matches!(self.shutdown, Shutdown::FinSent) {
                self.post_marker(qp, cx, RingMarker::Drained)?;
                return Poll::Pending;
            }
            if self.peer != PeerPhase::Drained {
                return Poll::Pending;
            }
        }
        match self.role {
            StreamRole::Connector => self.probe(shared, cx)?,
            StreamRole::Acceptor => {
                let state = shared.state.lock().unwrap();
                if state.status != Status::Active || qp.is_closing() {
                    return Poll::Ready(Err(Error::ConnectionFault("ring closed before READY")));
                }
                shared.control.store(shared.protocol.ready_word(), READY)?;
                self.shutdown = Shutdown::Closing;
            }
        }
        Poll::Pending
    }
}

impl RingIo {
    pub fn peer_fin(&self) -> bool {
        self.barrier.peer_fin()
    }

    pub fn poll_shutdown<T>(
        &mut self,
        shared: &Shared<T>,
        cx: &mut Context<'_>,
        can_send_fin: bool,
        credits_drained: bool,
    ) -> Poll<Result<()>> {
        let qp = &shared.qp;
        let closing = matches!(self.barrier.shutdown, Shutdown::Closing);
        if !closing && qp.close_reason().is_none() {
            return self
                .barrier
                .poll(shared, cx, &self.incoming, can_send_fin, credits_drained);
        }
        // Let the driver dispatch any remaining ordered receives.
        if !self.retired || !self.incoming.drained() {
            return Poll::Pending;
        }
        if !closing {
            return Poll::Ready(Err(Error::ConnectionFault(
                "disconnect before ring barrier",
            )));
        }
        let expected = match self.barrier.role {
            StreamRole::Connector => CloseReason::LocalClose,
            StreamRole::Acceptor => CloseReason::PeerDisconnected,
        };
        if qp.cm_failed() {
            Poll::Ready(Err(Error::ConnectionFault("ring CM teardown failed")))
        } else if qp.close_reason() == Some(expected) {
            Poll::Ready(Ok(()))
        } else {
            Poll::Ready(Err(Error::ConnectionFault("unexpected ring disconnect")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credit_drained_requires_peer_fin_and_a_posted_local_fin() {
        let data = PeerPhase::Data;
        assert!(data.advance(RingMarker::Drained, true).is_err());
        let fin = data.advance(RingMarker::Fin, false).unwrap();
        assert!(fin.is_final(RingProtocol::Read));
        assert!(!fin.is_final(RingProtocol::Credit));
        assert!(fin.advance(RingMarker::Fin, true).is_err());
        assert!(fin.advance(RingMarker::Drained, false).is_err());
        let drained = fin.advance(RingMarker::Drained, true).unwrap();
        assert!(drained.is_final(RingProtocol::Credit));
        assert!(drained.advance(RingMarker::Drained, true).is_err());
    }
}
