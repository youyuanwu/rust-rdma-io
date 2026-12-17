//! Application handles never own a CQ reader or keep a retired QP alive.

use std::sync::atomic::AtomicU8;
use std::sync::{Arc, Mutex, OnceLock};

use futures::channel::oneshot;
use futures::future::{FutureExt, Shared};

use super::driver::{Endpoint, RUNNING};
use super::op::private::Terminal;
use super::{Operation, PostError, RdmaBuf, RdmaBufMut, RecvEvent, Submitted, op};
use crate::pd::ProtectionDomain;
use crate::{Error, Result};

/// First terminal outcome. This does not establish that DMA has stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseReason {
    LocalClose,
    LocalAbort,
    PeerDisconnected,
    CmFailure,
    QpFailure,
    CqFailure,
    DeviceFailure,
    DriverExited,
}

pub(super) struct Lifecycle {
    pub(super) request: AtomicU8,
    reason: OnceLock<CloseReason>,
    sender: Mutex<Option<oneshot::Sender<CloseReason>>>,
    closed: Shared<oneshot::Receiver<CloseReason>>,
}

impl Lifecycle {
    pub(super) fn new() -> Self {
        let (sender, receiver) = oneshot::channel();
        Self {
            request: AtomicU8::new(RUNNING),
            reason: OnceLock::new(),
            sender: Mutex::new(Some(sender)),
            closed: receiver.shared(),
        }
    }

    pub(super) fn finish(&self, reason: CloseReason) {
        if self.reason.set(reason).is_ok() {
            let sender = self.sender.lock().unwrap().take().expect("first close");
            let _ = sender.send(reason);
        }
    }

    pub(super) async fn closed(&self) -> CloseReason {
        if let Some(&reason) = self.reason.get() {
            return reason;
        }
        self.closed.clone().await.expect("lifecycle owns sender")
    }
}

/// An RC QP in INIT. Only receives can be posted before the CM handshake.
#[must_use = "call connect after posting any initial receives"]
pub struct PreparedQueuePair(pub(super) Endpoint);

impl PreparedQueuePair {
    pub fn pd(&self) -> &Arc<ProtectionDomain> {
        &self.0.pd
    }

    /// Post a receive now. Await its ticket after establishing the connection.
    pub fn try_submit<B: RdmaBufMut + 'static>(
        &self,
        recv: op::Recv<B>,
    ) -> std::result::Result<Submitted<op::Recv<B>>, PostError<op::Recv<B>>> {
        self.0.try_submit(recv)
    }

    /// Initiate the connection, or accept it for a listener's incoming QP.
    pub async fn connect(self) -> Result<QueuePair> {
        self.0.establish().await?;
        Ok(QueuePair(Arc::new(self.0)))
    }
}

/// A shareable established RC connection. Dropping the last handle requests abort.
#[derive(Clone)]
pub struct QueuePair(Arc<Endpoint>);

impl Endpoint {
    fn try_submit<Op: Operation>(
        &self,
        op: Op,
    ) -> std::result::Result<Submitted<Op>, PostError<Op>> {
        let Some(qp) = self.submitter.upgrade() else {
            return Err(PostError::Rejected(
                Error::ConnectionFault("QP retired"),
                op,
            ));
        };
        let result = qp.try_post(op);
        if matches!(result, Err(PostError::Fault(_))) {
            self.abort_with(CloseReason::QpFailure);
        }
        result
    }
}

impl QueuePair {
    /// Register buffers in this connection's protection domain.
    pub fn pd(&self) -> &Arc<ProtectionDomain> {
        &self.0.pd
    }

    /// Post immediately, returning the input on a confirmed rejection.
    pub fn try_submit<Op: Operation>(
        &self,
        op: Op,
    ) -> std::result::Result<Submitted<Op>, PostError<Op>> {
        self.0.try_submit(op)
    }

    /// Wait for admission, post directly, then collect the typed completion.
    /// If posting is ambiguous, observe `closed()` instead of reclaiming memory.
    pub async fn submit<Op: Operation>(&self, op: Op) -> Op::Output {
        let Some(qp) = self.0.submitter.upgrade() else {
            return op.finish(Terminal(Err(Error::ConnectionFault("QP retired"))));
        };
        let result = qp.post(op).await;
        drop(qp);
        match result {
            Ok(ticket) => ticket.await,
            Err(PostError::Rejected(error, op)) => op.finish(Terminal(Err(error))),
            Err(PostError::Fault(error)) => {
                tracing::error!(%error, "operation cannot safely return its buffer");
                self.0.abort_with(CloseReason::QpFailure);
                std::future::pending().await
            }
        }
    }

    /// Send the readable payload, returning the original buffer.
    pub async fn send<B: RdmaBuf + 'static>(&self, buf: B) -> (Result<()>, B) {
        self.submit(op::Send::new(buf)).await
    }

    /// Receive into the full writable capacity of the supplied buffer.
    pub async fn recv_into<B: RdmaBufMut + 'static>(&self, buf: B) -> (Result<RecvEvent>, B) {
        self.submit(op::Recv::new(buf)).await
    }

    /// Drain accepted sends and disconnect. Cancelling the wait does not
    /// cancel shutdown. Use `abort` to override an unbounded graceful wait.
    pub async fn close(&self) -> Result<()> {
        self.0.request_close();
        match self.closed().await {
            CloseReason::LocalClose => Ok(()),
            _ => Err(Error::ConnectionFault("QP did not close gracefully")),
        }
    }

    /// Stop admission and request forced retirement without waiting for DMA.
    pub fn abort(&self) {
        self.0.abort_with(CloseReason::LocalAbort);
    }

    /// Observe termination without requesting shutdown.
    pub async fn closed(&self) -> CloseReason {
        self.0.life.closed().await
    }

    pub fn close_reason(&self) -> Option<CloseReason> {
        self.0.life.reason.get().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observers_survive_cancellation_and_see_the_first_reason() {
        let life = Lifecycle::new();
        let mut first = Box::pin(life.closed());
        let mut other = Box::pin(life.closed());
        assert!(first.as_mut().now_or_never().is_none());
        assert!(other.as_mut().now_or_never().is_none());
        assert!(life.closed().now_or_never().is_none());
        life.finish(CloseReason::PeerDisconnected);
        life.finish(CloseReason::DriverExited);
        for result in [
            first.now_or_never(),
            other.now_or_never(),
            life.closed().now_or_never(),
        ] {
            assert_eq!(result, Some(CloseReason::PeerDisconnected));
        }
    }
}
