//! Application handles never own a CQ reader or keep a retired QP alive.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use futures::channel::oneshot;
use futures::future::{FutureExt, Shared};
use futures::stream::{self, BoxStream, StreamExt};

use super::driver::{Endpoint, RUNNING};
use super::op::private::{Direction, Terminal};
use super::post::Submitter;
use super::receive::Managed;
use super::registry::{Lane, LaneKey, LaneOp};
use super::remote::Exports;
use super::{
    CmHandshake, ExportId, ExportedWords, Operation, PoolConfig, PostError, PreparedExport,
    RdmaBuf, RdmaBufMut, ReceivedBuf, RecvEvent, RegisteredBuf, RegisteredWords, RemoteAccess,
    RemoteRegion, SharedExport, SharedRegisteredMemory, Submitted, op,
};
use crate::pd::ProtectionDomain;
use crate::{Error, Result};

/// First terminal outcome. This does not establish that DMA has stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseReason {
    /// The local endpoint requested an orderly close.
    LocalClose,
    /// The local endpoint requested an abort.
    LocalAbort,
    /// The peer disconnected through the connection manager.
    PeerDisconnected,
    /// The connection manager failed during connection handling.
    CmFailure,
    /// A queue pair fault terminated the connection.
    QpFailure,
    /// The driver lost a completion queue serving this connection.
    CqFailure,
    /// A device fault invalidated the connection.
    DeviceFailure,
    /// The progress driver exited before normal connection termination.
    DriverExited,
}

pub(super) struct Lifecycle {
    pub(super) request: AtomicU8,
    pub(super) exports: Exports,
    reason: OnceLock<CloseReason>,
    cm_failed: AtomicBool,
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
            cm_failed: AtomicBool::new(false),
            sender: Mutex::new(Some(sender)),
            closed: receiver.shared(),
        }
    }

    pub(super) fn finish(&self, reason: CloseReason) {
        // The reciprocal disconnect can fail after PeerDisconnected was published.
        if reason == CloseReason::CmFailure {
            self.cm_failed.store(true, Ordering::Release);
        }
        if self.reason.set(reason).is_ok() {
            let sender = self.sender.lock().unwrap().take().expect("first close");
            let _ = sender.send(reason);
        }
    }

    pub(super) fn is_closing(&self) -> bool {
        // Abort publishes the reason before waking the driver. An observer
        // may run synchronously inside that notification.
        self.request.load(Ordering::Acquire) != RUNNING || self.reason.get().is_some()
    }

    pub(super) fn cm_failed(&self) -> bool {
        self.cm_failed.load(Ordering::Acquire)
    }

    pub(super) async fn closed(&self) -> CloseReason {
        if let Some(&reason) = self.reason.get() {
            return reason;
        }
        self.closed.clone().await.expect("lifecycle owns sender")
    }
}

/// An RC QP in INIT. Only receives can be posted before the CM handshake.
#[must_use = "call establish after posting any initial receives"]
pub struct PreparedQueuePair(pub(super) Endpoint, pub(super) Option<CmHandshake>);

impl PreparedQueuePair {
    pub(super) fn recv_lane(&self, depth: usize) -> Result<Lane<op::Recv<RegisteredBuf>>> {
        self.0.lane(depth)
    }

    pub(super) fn prepost_lane(
        &self,
        lane: &Lane<op::Recv<RegisteredBuf>>,
        op: op::Recv<RegisteredBuf>,
    ) -> std::result::Result<LaneKey<op::Recv<RegisteredBuf>>, PostError<op::Recv<RegisteredBuf>>>
    {
        self.0.try_with(op, |qp, op| qp.try_post_lane(lane, op))
    }

    /// Effective limits for preposting and planning control headroom.
    pub fn capabilities(&self) -> Result<QpCapabilities> {
        self.0.capabilities()
    }

    /// Protection domain for registering buffers before establishment.
    pub fn pd(&self) -> &Arc<ProtectionDomain> {
        &self.0.pd
    }

    /// The incoming CM request on an acceptor, or `None` on a connector.
    /// Dropping an unestablished acceptor requests rejection of this child.
    pub fn request(&self) -> Option<&CmHandshake> {
        self.1.as_ref()
    }

    /// Publish a remote-write grant before advertising its descriptor in CM
    /// private data. The QP retains it even if establishment is cancelled.
    pub fn publish_shared(&self, memory: SharedRegisteredMemory) -> Result<SharedExport> {
        self.0.publish_shared(memory)
    }

    /// Post a receive now. Await its ticket after establishing the connection.
    pub fn try_submit<B: RdmaBufMut + 'static>(
        &self,
        recv: op::Recv<B>,
    ) -> std::result::Result<Submitted<op::Recv<B>>, PostError<op::Recv<B>>> {
        self.0.try_submit(recv)
    }

    /// Initiate the connection, or accept it for a listener's incoming QP.
    pub async fn establish(self) -> Result<QueuePair> {
        self.establish_with_pool(None).await
    }

    /// Send a CM request or response and return the peer's handshake.
    /// On an acceptor the returned handshake is the original request, not
    /// the passive ESTABLISHED event, which can omit connection parameters.
    pub async fn establish_with_handshake(
        self,
        handshake: CmHandshake,
    ) -> Result<(QueuePair, CmHandshake)> {
        let (qp, peer) = self.exchange_handshake(handshake).await?;
        qp.0.require_live()?;
        Ok((qp, peer))
    }

    async fn exchange_handshake(self, handshake: CmHandshake) -> Result<(QueuePair, CmHandshake)> {
        let response = self.0.establish(None, handshake).await?;
        Ok((QueuePair(Arc::new(self.0)), self.1.unwrap_or(response)))
    }

    // A stream with both lanes prepared can drain queued receives even if
    // the peer disconnected between ESTABLISHED and polling the reply.
    pub(super) async fn establish_with_write_lane<B: op::Payload + 'static>(
        self,
        handshake: CmHandshake,
        depth: usize,
    ) -> Result<(QueuePair, CmHandshake, Lane<op::Write<B>>)>
    where
        op::Write<B>: LaneOp,
    {
        let writes = self.0.lane(depth)?;
        let (qp, peer) = self.exchange_handshake(handshake).await?;
        if let Err(error) = qp.0.require_live()
            && qp.close_reason() != Some(CloseReason::PeerDisconnected)
        {
            return Err(error);
        }
        Ok((qp, peer, writes))
    }

    // Only the one-step setup paths may supply a pool, before the QP escapes.
    pub(super) async fn establish_with_pool(
        mut self,
        config: Option<PoolConfig>,
    ) -> Result<QueuePair> {
        let receives = if let Some(config) = config {
            let (pool, inbox) = Managed::new(self.pd(), config)?;
            self.0.inbox = Some(inbox);
            Some(Box::new(pool))
        } else {
            None
        };
        self.0.establish(receives, CmHandshake::default()).await?;
        self.0.require_live()?;
        Ok(QueuePair(Arc::new(self.0)))
    }
}

/// A shareable established RC connection. Dropping the last handle requests abort.
#[derive(Clone)]
pub struct QueuePair(Arc<Endpoint>);

/// Usable operation capacities, including the driver's per-QP budget.
#[derive(Clone, Copy, Debug)]
pub struct QpCapabilities {
    /// Maximum outstanding send-side operations, including READs and atomics.
    pub send_capacity: usize,
    /// Maximum outstanding receive work requests.
    pub recv_capacity: usize,
    /// Concurrent outbound READs and atomics combined. Zero until established.
    pub read_capacity: usize,
    /// Can initiate CAS/FAA against a peer's atomic grant.
    pub atomic_initiator: bool,
    /// Can publish atomic grants on this connection.
    pub atomic_responder: bool,
    /// Whether the connection supports SEND and WRITE with immediate data.
    pub immediate_data: bool,
}

impl Endpoint {
    fn require_live(&self) -> Result<()> {
        self.submitter
            .upgrade()
            .ok_or(Error::ConnectionFault("QP retired during establishment"))?;
        Ok(())
    }

    fn publish_shared(&self, memory: SharedRegisteredMemory) -> Result<SharedExport> {
        self.check_export_open()?;
        self.life.publish_shared(&self.pd, memory)
    }

    fn capabilities(&self) -> Result<QpCapabilities> {
        let qp = self
            .submitter
            .upgrade()
            .ok_or(Error::ConnectionFault("QP retired"))?;
        let read_capacity = qp.registry.read_capacity();
        Ok(QpCapabilities {
            send_capacity: qp.registry.capacity(Direction::Send),
            recv_capacity: qp.registry.capacity(Direction::Recv),
            read_capacity,
            atomic_initiator: read_capacity != 0
                && super::provider::supports_atomics(self.pd.context()),
            atomic_responder: qp
                .atomic_responder
                .load(std::sync::atomic::Ordering::Acquire),
            immediate_data: self.pd.context().transport_type()
                == Some(rdma_io_sys::IBV_TRANSPORT_IB),
        })
    }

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
        self.try_with(op, Submitter::try_post)
    }

    fn lane<Op: LaneOp>(&self, depth: usize) -> Result<Lane<Op>> {
        self.check_policy::<Op>()?;
        self.submitter
            .upgrade()
            .ok_or(Error::ConnectionFault("QP retired"))?
            .registry
            .lane(depth)
    }

    fn try_with<Op: Operation, T>(
        &self,
        op: Op,
        post: impl FnOnce(&Submitter<super::cm::VerbsQp>, Op) -> std::result::Result<T, PostError<Op>>,
    ) -> std::result::Result<T, PostError<Op>> {
        if let Err(error) = self.check_policy::<Op>() {
            return Err(PostError::Rejected(error, op));
        }
        let Some(qp) = self.submitter.upgrade() else {
            return Err(PostError::Rejected(
                Error::ConnectionFault("QP retired"),
                op,
            ));
        };
        let result = post(&qp, op);
        if matches!(result, Err(PostError::Fault(_))) {
            self.abort_with(CloseReason::QpFailure);
        }
        result
    }
}

impl QueuePair {
    pub(super) fn write_lane<B: op::Payload + 'static>(
        &self,
        depth: usize,
    ) -> Result<Lane<op::Write<B>>>
    where
        op::Write<B>: LaneOp,
    {
        self.0.lane(depth)
    }

    pub(super) fn try_submit_lane<Op: LaneOp>(
        &self,
        lane: &Lane<Op>,
        op: Op,
    ) -> std::result::Result<LaneKey<Op>, PostError<Op>> {
        self.0.try_with(op, |qp, op| qp.try_post_lane(lane, op))
    }

    /// Remote address supplied by RDMA CM during connection setup.
    pub fn peer_addr(&self) -> Option<std::net::SocketAddr> {
        self.0.peer_addr
    }

    /// Query the effective operation limits for this established queue pair.
    pub fn capabilities(&self) -> Result<QpCapabilities> {
        self.0.capabilities()
    }

    /// Admission can stop before the terminal CM reason is known.
    pub fn is_closing(&self) -> bool {
        self.0.life.is_closing()
            || self
                .0
                .submitter
                .upgrade()
                .is_none_or(|qp| qp.registry.send_closed())
    }

    /// Wait for all accepted WRs and any responder drain without initiating
    /// shutdown. This does not collect tickets or reclaim exported memory.
    pub async fn retired(&self) -> Result<()> {
        self.0.life.exports.retired().await
    }

    /// Register buffers in this connection's dedicated protection domain.
    /// Creating additional QPs on this PD is not permitted.
    pub fn pd(&self) -> &Arc<ProtectionDomain> {
        &self.0.pd
    }

    /// Stage a dedicated allocation. No registration or key exists until
    /// [`PreparedExport::publish`] succeeds.
    ///
    /// Reclaim after closure. On iWARP, READ-capable grants must be
    /// smaller than one system page. See [`PreparedExport::publish`].
    /// [`RemoteAccess::Atomic`] requires an atomic responder and an
    /// eight-byte-aligned allocation of at least eight bytes.
    pub fn export(&self, bytes: Vec<u8>, access: RemoteAccess) -> Result<PreparedExport> {
        self.0.check_export_open()?;
        if bytes.is_empty() {
            return Err(Error::InvalidArg(
                "cannot export an empty allocation".into(),
            ));
        }
        if access == RemoteAccess::Atomic {
            if !self.capabilities()?.atomic_responder {
                return Err(Error::InvalidArg("QP cannot export atomic memory".into()));
            }
            if bytes.len() < 8 || !bytes.as_ptr().addr().is_multiple_of(8) {
                return Err(Error::InvalidArg(
                    "atomic export requires an aligned 8-byte word".into(),
                ));
            }
        }
        Ok(PreparedExport {
            endpoint: Arc::downgrade(&self.0),
            bytes,
            access,
        })
    }

    /// Publish a copy-only remote-write buffer registered on this QP's PD.
    pub fn publish_shared(&self, memory: SharedRegisteredMemory) -> Result<SharedExport> {
        self.0.publish_shared(memory)
    }

    /// Publish remote-read-only words registered on this QP's PD.
    /// See [`ExportedWords`] for the limits of concurrent publication.
    pub fn publish_words(&self, memory: RegisteredWords) -> Result<ExportedWords> {
        self.0.check_export_open()?;
        self.0.life.publish_words(&self.0.pd, memory)
    }

    /// Deregister a published word array by ID after close or abort.
    pub async fn reclaim_words(&self, id: ExportId) -> Result<()> {
        self.0.life.reclaim_words(id).await
    }

    /// Number of grants still awaiting release, including detached ones.
    pub fn outstanding_exports(&self) -> usize {
        self.0.life.exports.len()
    }

    /// After close or abort, await QP retirement and recover an exported
    /// vector by ID. This never initiates shutdown. Cancellation is retryable.
    pub async fn reclaim_export(&self, id: ExportId) -> Result<Vec<u8>> {
        self.0.life.reclaim(id).await
    }

    /// Reclaim a copy-only buffer by ID after close or abort. Stops new
    /// copies and waits for active copies before deregistration.
    pub async fn reclaim_shared(&self, id: ExportId) -> Result<()> {
        self.0.life.reclaim_shared(id).await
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

    /// Replace an aligned remote word if it equals `compare`. Returns the
    /// original value even on mismatch, and the registered result buffer.
    /// See [`op::CompareAndSwap`] for buffer requirements. `offset` is in bytes.
    pub async fn compare_and_swap<B: RdmaBufMut + 'static>(
        &self,
        buf: B,
        remote: RemoteRegion,
        offset: usize,
        compare: u64,
        swap: u64,
    ) -> (Result<u64>, B) {
        self.submit(op::CompareAndSwap::new(buf, remote, offset, compare, swap))
            .await
    }

    /// Add to an aligned remote word, returning the original value and
    /// the registered result buffer. The offset is in bytes.
    /// See [`op::FetchAndAdd`] for buffer requirements. Dropping a posted
    /// operation does not cancel the addition.
    pub async fn fetch_and_add<B: RdmaBufMut + 'static>(
        &self,
        buf: B,
        remote: RemoteRegion,
        offset: usize,
        add: u64,
    ) -> (Result<u64>, B) {
        self.submit(op::FetchAndAdd::new(buf, remote, offset, add))
            .await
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

    /// Stop accepting new sends and request graceful disconnect. The driver
    /// continues draining; observe [`Self::closed`] or [`Self::retired`].
    pub fn request_close(&self) {
        self.0.request_close();
    }

    /// Drain accepted sends and disconnect. Cancelling the wait does not
    /// cancel shutdown. Use `abort` to override an unbounded graceful wait.
    pub async fn close(&self) -> Result<()> {
        self.request_close();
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
    /// An unexplained work request flush stops admission but waits for CM
    /// or the disconnect deadline. This does not wait for final WR retirement.
    pub async fn closed(&self) -> CloseReason {
        self.0.life.closed().await
    }

    /// Return the first terminal reason if known, without waiting for retirement.
    pub fn close_reason(&self) -> Option<CloseReason> {
        self.0.life.reason.get().copied()
    }

    /// Whether CM failed, including a failed reciprocal disconnect after
    /// [`Self::closed`] reported [`CloseReason::PeerDisconnected`]. Check
    /// after [`Self::retired`] succeeds for the final local CM outcome.
    pub fn cm_failed(&self) -> bool {
        self.0.life.cm_failed()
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
