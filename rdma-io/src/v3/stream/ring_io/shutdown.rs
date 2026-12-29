//! FIN and the READY barrier preceding CM disconnect.

use std::pin::Pin;
use std::task::{Context, Poll, ready};

use super::{RingIo, Shared, Status, receive::Incoming};
use crate::v3::stream::ring::{FIN, READY, READY_WORD, ReadFeedback};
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
    Probe(Submitted<op::Read<RegisteredSlice>>),
    Closing,
}

pub(super) struct Barrier {
    role: StreamRole,
    remote_control: RemoteRegion,
    token: Option<RegisteredBuf>,
    shutdown: Shutdown,
    pub(super) peer_fin: bool,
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
            peer_fin: false,
        }
    }

    // Reuse the completed token RECV for the FIN SEND and the four-byte
    // finish READ. These operations never overlap one another.
    fn post_fin(&mut self, qp: &QueuePair, cx: &mut Context<'_>) -> Result<()> {
        let mut slot = self.token.take().expect("idle control slot");
        slot.as_mut_slice()[0] = FIN;
        slot.set_len(1)?;
        match qp.try_submit(op::Send::new(slot)) {
            Ok(ticket) => self.shutdown = Shutdown::Fin(ticket),
            Err(PostError::Rejected(Error::WouldBlock, op)) => self.token = Some(op.into_inner()),
            Err(error) => return Err(post_error(error)),
        }
        cx.waker().wake_by_ref();
        Ok(())
    }

    fn probe<T>(&mut self, shared: &Shared<T>, cx: &mut Context<'_>) -> Result<()> {
        let sample = self.token.take().expect("idle control slot").slice(..4);
        let ready_offset = ReadFeedback::SIZE;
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
    ) -> Poll<Result<()>> {
        let qp = &shared.qp;
        match &mut self.shutdown {
            Shutdown::Data => {
                if can_send_fin && !incoming.has_pending() {
                    self.post_fin(qp, cx)?;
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
            Shutdown::Probe(ticket) => {
                let (result, sample) = ready!(Pin::new(ticket).poll(cx));
                result?;
                match u32::from_ne_bytes(sample.as_slice().try_into().expect("four-byte READ")) {
                    0 => {
                        self.token = Some(sample.into_inner());
                        self.shutdown = Shutdown::FinSent;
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
            Shutdown::FinSent => {}
            Shutdown::Closing => unreachable!(),
        }
        if !self.peer_fin {
            return Poll::Pending;
        }
        match self.role {
            StreamRole::Connector => self.probe(shared, cx)?,
            StreamRole::Acceptor => {
                let state = shared.state.lock().unwrap();
                if state.status != Status::Active || qp.is_closing() {
                    return Poll::Ready(Err(Error::ConnectionFault("ring closed before READY")));
                }
                shared.control.store(READY_WORD, READY)?;
                self.shutdown = Shutdown::Closing;
            }
        }
        Poll::Pending
    }
}

impl RingIo {
    pub fn poll_shutdown<T>(
        &mut self,
        shared: &Shared<T>,
        cx: &mut Context<'_>,
        can_send_fin: bool,
    ) -> Poll<Result<()>> {
        let qp = &shared.qp;
        let closing = matches!(self.barrier.shutdown, Shutdown::Closing);
        if !closing && qp.close_reason().is_none() {
            return self.barrier.poll(shared, cx, &self.incoming, can_send_fin);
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
