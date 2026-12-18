//! Application handles never own a CQ reader or keep a retired QP alive.

use std::sync::atomic::AtomicU8;
use std::sync::{Arc, Mutex, OnceLock};

use futures::channel::oneshot;
use futures::future::{FutureExt, Shared};
use futures::stream::{self, BoxStream, StreamExt};

use super::driver::{Endpoint, RUNNING};
use super::op::private::{Direction, Terminal};
use super::post::Submitter;
use super::receive::Managed;
use super::remote::Exports;
use super::{
    ExportId, Operation, PoolConfig, PostError, PreparedExport, RdmaBuf, RdmaBufMut, ReceivedBuf,
    RecvEvent, RemoteAccess, RemoteRegion, Submitted, op,
};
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
    pub(super) exports: Exports,
    reason: OnceLock<CloseReason>,
    sender: Mutex<Option<oneshot::Sender<CloseReason>>>,
    closed: Shared<oneshot::Receiver<CloseReason>>,
}

impl Lifecycle {
    pub(super) fn new() -> Self {
        let (sender, receiver) = oneshot::channel();
        Self {
            request: AtomicU8::new(RUNNING),
            exports: Exports::default(),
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
        self.0.establish(None).await?;
        Ok(QueuePair(Arc::new(self.0)))
    }

    // Called only on a fresh QP, before any explicit receives can be posted.
    pub(super) async fn connect_managed(mut self, config: PoolConfig) -> Result<QueuePair> {
        let (pool, inbox) = Managed::new(self.pd(), config)?;
        self.0.inbox = Some(inbox);
        self.0.establish(Some(Box::new(pool))).await?;
        Ok(QueuePair(Arc::new(self.0)))
    }
}

/// A shareable established RC connection. Dropping the last handle requests abort.
#[derive(Clone)]
pub struct QueuePair(Arc<Endpoint>);

impl Endpoint {
    pub(super) fn check_export_open(&self) -> Result<()> {
        let qp = self
            .submitter
            .upgrade()
            .ok_or(Error::ConnectionFault("QP retired"))?;
        if qp.registry.send_closed() {
            return Err(Error::ConnectionFault("queue admission closed"));
        }
        Ok(())
    }

    fn check_policy<Op: Operation>(&self) -> Result<()> {
        if Op::DIRECTION == Direction::Recv && self.inbox.is_some() {
            return Err(Error::InvalidArg(
                "explicit RECV on a managed receive queue".into(),
            ));
        }
        Ok(())
    }

    fn try_submit<Op: Operation>(
        &self,
        op: Op,
    ) -> std::result::Result<Submitted<Op>, PostError<Op>> {
        if let Err(error) = self.check_policy::<Op>() {
            return Err(PostError::Rejected(error, op));
        }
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

    /// Stage a dedicated allocation. No registration or key exists until
    /// [`PreparedExport::publish`] succeeds.
    ///
    /// The key grants access through this connection's **PD**, not just this QP.
    /// Do not share the PD with unrelated QPs. Closing the connection does not
    /// reclaim published exports.
    pub fn export(&self, bytes: Vec<u8>, access: RemoteAccess) -> Result<PreparedExport> {
        self.0.check_export_open()?;
        if bytes.is_empty() {
            return Err(Error::InvalidArg(
                "cannot export an empty allocation".into(),
            ));
        }
        Ok(PreparedExport {
            endpoint: Arc::downgrade(&self.0),
            bytes,
            access,
        })
    }

    /// Number of grants still awaiting verified release, including detached ones.
    pub fn outstanding_exports(&self) -> usize {
        self.0.life.exports.len()
    }

    /// Complete an application-level peer release, even after the receipt
    /// was dropped or the connection closed. Reject stale or foreign IDs.
    ///
    /// # Safety
    /// All previous accesses to this grant must have finished and all future
    /// accesses must be excluded, including through other QPs and descriptor
    /// copies. A disconnect or a timeout is not proof of either condition.
    pub unsafe fn reclaim_export_after_quiescence(&self, id: ExportId) -> Result<Vec<u8>> {
        // SAFETY: the caller guarantees quiescence for this grant.
        unsafe { self.0.life.exports.reclaim(id) }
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
        if let Err(error) = self.0.check_policy::<Op>() {
            return op.finish(Terminal(Err(error)));
        }
        match Submitter::post(&self.0.submitter, op).await {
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

    /// Send a message with raw immediate bits on InfiniBand/RoCE.
    /// Pass `()` instead of a buffer for a control-only message.
    pub async fn send_with_imm<B: op::Payload + 'static>(
        &self,
        buf: B,
        imm: u32,
    ) -> (Result<()>, B) {
        self.submit(op::Send::with_imm(buf, imm)).await
    }

    /// Read `buf.capacity()` bytes at a byte offset within the remote region.
    /// Success sets the payload length to capacity. Empty destinations are rejected.
    pub async fn read<B: RdmaBufMut + 'static>(
        &self,
        buf: B,
        remote: RemoteRegion,
        offset: usize,
    ) -> (Result<()>, B) {
        self.submit(op::Read::new(buf, remote, offset)).await
    }

    /// Write `buf.len()` bytes at a byte offset within the remote region.
    /// Local completion does not imply that the peer application consumed the data.
    pub async fn write<B: RdmaBuf + 'static>(
        &self,
        buf: B,
        remote: RemoteRegion,
        offset: usize,
    ) -> (Result<()>, B) {
        self.submit(op::Write::new(buf, remote, offset)).await
    }

    /// Write and consume one explicit peer receive for a [`RecvEvent::RemoteWrite`]
    /// notification on InfiniBand/RoCE. Pass `()` for a zero-byte write.
    pub async fn write_with_imm<B: op::Payload + 'static>(
        &self,
        buf: B,
        remote: RemoteRegion,
        offset: usize,
        imm: u32,
    ) -> (Result<()>, B) {
        self.submit(op::Write::with_imm(buf, remote, offset, imm))
            .await
    }

    /// Receive into the full writable capacity of the supplied buffer.
    pub async fn recv_into<B: RdmaBufMut + 'static>(&self, buf: B) -> (Result<RecvEvent>, B) {
        self.submit(op::Recv::new(buf)).await
    }

    async fn next_message(&self) -> Option<Result<ReceivedBuf>> {
        let Some(inbox) = &self.0.inbox else {
            return Some(Err(Error::InvalidArg(
                "QP has no managed receive pool".into(),
            )));
        };
        if let Some(message) = inbox.next().await {
            return Some(message);
        }
        match self.closed().await {
            CloseReason::LocalClose => None,
            _ => Some(Err(Error::ConnectionFault(
                "managed receive queue terminated",
            ))),
        }
    }

    /// Take the next message from a managed receive pool. A cancelled wait
    /// consumes nothing. Release messages promptly to allow replenishment.
    /// Successful messages can still be delivered after [`Self::closed`].
    /// An unused receive flushed at disconnect is not a message.
    pub async fn recv(&self) -> Result<ReceivedBuf> {
        self.next_message()
            .await
            .unwrap_or(Err(Error::ConnectionFault("QP closed")))
    }

    /// A view of the same queue as [`Self::recv`]. Ends after a clean local
    /// close or one terminal error. Dropping the stream leaves messages queued.
    pub fn receives(&self) -> BoxStream<'_, Result<ReceivedBuf>> {
        stream::unfold(Some(self), |qp| async move {
            let qp = qp?;
            let item = qp.next_message().await?;
            let next = item.is_ok().then_some(qp);
            Some((item, next))
        })
        .boxed()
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

    /// Observe the first confirmed terminal reason without requesting shutdown.
    /// An unexplained managed receive flush stops admission but waits for CM
    /// or the disconnect deadline. This does not wait for final WR retirement.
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
