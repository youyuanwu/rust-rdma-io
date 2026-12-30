#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::io::{self, IoSlice};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, ready};

use futures::future::BoxFuture;
use futures::task::AtomicWaker;
use futures_io::{AsyncRead, AsyncWrite};

use super::lifecycle::Lifecycle;
use super::{AbortTarget, StreamAbort, StreamRole, flushed, post_error};
use crate::v3::{
    CloseReason, DriverHandle, Listener, PoolConfig, PostError, PreparedQueuePair, QueueDepths,
    QueuePair, RdmaBuf, RdmaBufMut, RecvEvent, RegisteredBuf, RegisteredBufPool, Submitted, op,
};
use crate::{Error, Result};

/// Pool counts describe data slots. [`Self::queue_depths`] adds receive
/// headroom for one deferred repost and the peer's shutdown messages.
/// Each sender's buffer size must fit the peer's buffers; no sizes are negotiated.
#[derive(Clone, Copy, Debug)]
pub struct SendRecvConfig {
    /// Registered slots for outstanding outbound messages.
    pub send: PoolConfig,
    /// Base receive slots before adding repost and shutdown headroom.
    pub recv: PoolConfig,
}

impl Default for SendRecvConfig {
    fn default() -> Self {
        Self {
            send: PoolConfig {
                buffer_size: 64 * 1024,
                buffer_count: 1,
            },
            recv: PoolConfig {
                buffer_size: 64 * 1024,
                buffer_count: 8,
            },
        }
    }
}

impl SendRecvConfig {
    /// Size both peers for a pipeline of `depth` requests, with a spare send
    /// slot and two receive windows to cover delayed reposts.
    pub fn for_depth(depth: usize) -> Result<Self> {
        if !(1..=(i32::MAX as usize - 3) / 2).contains(&depth) {
            return Err(Error::InvalidArg("invalid stream pipeline depth".into()));
        }

        let mut config = Self::default();
        config.send.buffer_count = depth + 1;
        config.recv.buffer_count = (depth * 2).max(8);
        Ok(config)
    }

    /// Per-connection reservation, including controls, for sizing shared CQs.
    pub fn queue_depths(self, role: StreamRole) -> Result<QueueDepths> {
        for pool in [self.send, self.recv] {
            if !(1..=i32::MAX as usize).contains(&pool.buffer_count)
                || !(1..=u32::MAX as usize).contains(&pool.buffer_size)
            {
                return Err(Error::InvalidArg(format!("invalid stream pool: {pool:?}")));
            }
        }
        let extra = match role {
            StreamRole::Connector => 3,
            StreamRole::Acceptor => 2,
        };
        let recv = self
            .recv
            .buffer_count
            .checked_add(extra)
            .filter(|&n| n <= i32::MAX as usize)
            .ok_or_else(|| Error::InvalidArg("stream receive depth overflow".into()))?;
        Ok(QueueDepths {
            send: self.send.buffer_count as u32,
            recv: recv as u32,
        })
    }
}

type SendTicket = Submitted<op::Send<RegisteredBuf>>;
const DRAINED: u8 = 2;
const BUDGET: usize = 32;

enum Phase {
    Open,
    Sealed,
    PostingFin,
    FinPosted(SendTicket),
    FinSent,
    DrainedPosted(SendTicket),
    Closing,
}

enum Repost {
    Idle,
    Posting,
    Deferred(RegisteredBuf),
    Stopped,
}

enum Retirement {
    Pending(BoxFuture<'static, Result<()>>),
    Retired,
    Failed,
}

struct State {
    phase: Phase,
    posting_send: bool,
    sends: VecDeque<SendTicket>,
    receives: VecDeque<Submitted<op::Recv<RegisteredBuf>>>,
    readable: VecDeque<RegisteredBuf>,
    offset: usize,
    repost: Repost,
    peer_fin: bool,
    peer_drained: bool,
    invalid_receive: bool,
    failure: Option<Error>,
}

struct Control {
    qp: QueuePair,
    role: StreamRole,
    pool: RegisteredBufPool,
    state: Mutex<State>,
    reader: AtomicWaker,
    writer: AtomicWaker,
    life: Lifecycle,
}

impl AbortTarget for Control {
    fn abort(&self) {
        if self.life.abort() {
            self.stop();
        }
    }
}

/// An ordered byte stream over plain RC SEND/RECV, with no wire framing.
///
/// Drive both [`SendRecvDriver`] and the shared RDMA driver from setup.
/// Writes post one SEND and may accept
/// a prefix. Flush waits for local completions, not peer consumption. Close
/// seals writes and sends FIN; reads remain available. Normal drop releases
/// unread data and requests graceful shutdown. Keep reading while writing on
/// both peers: unread data eventually exhausts the bounded receive queues.
pub struct SendRecvStream {
    control: Arc<Control>,
}

/// Collects SEND completions, takes over receives at write shutdown and
/// completes the FIN/DRAINED barrier. Success includes local QP retirement.
/// Bound the wait for peer FIN; dropping an unfinished driver aborts it.
#[must_use = "drive this future alongside the stream and check its result"]
pub struct SendRecvDriver {
    control: Arc<Control>,
    closed: BoxFuture<'static, CloseReason>,
    reason: Option<CloseReason>,
    retirement: Retirement,
    done: bool,
}

impl Drop for SendRecvStream {
    fn drop(&mut self) {
        self.control.life.release();
    }
}

impl SendRecvStream {
    /// Remote address supplied by RDMA CM.
    pub fn peer_addr(&self) -> Option<SocketAddr> {
        self.control.qp.peer_addr()
    }

    /// Connect with stream-owned receives posted before the handshake.
    pub async fn connect(
        driver: &DriverHandle,
        addr: SocketAddr,
        config: SendRecvConfig,
    ) -> Result<(Self, SendRecvDriver)> {
        let role = StreamRole::Connector;
        let depths = config.queue_depths(role)?;
        let prepared = driver.prepare_connect(addr, depths).await?;
        Self::establish(prepared, config, depths, role).await
    }

    /// Accept with stream-owned receives posted before the handshake.
    pub async fn accept(
        listener: &Listener,
        config: SendRecvConfig,
    ) -> Result<(Self, SendRecvDriver)> {
        let role = StreamRole::Acceptor;
        let depths = config.queue_depths(role)?;
        let prepared = listener.prepare_accept(depths).await?;
        Self::establish(prepared, config, depths, role).await
    }

    async fn establish(
        prepared: PreparedQueuePair,
        config: SendRecvConfig,
        depths: QueueDepths,
        role: StreamRole,
    ) -> Result<(Self, SendRecvDriver)> {
        let caps = prepared.capabilities()?;
        let count = depths.recv as usize;
        if caps.recv_capacity < count || caps.send_capacity < depths.send as usize {
            return Err(Error::InvalidArg(
                "insufficient SEND/RECV QP capacity".into(),
            ));
        }
        let pool = RegisteredBufPool::new(prepared.pd(), config.send)?;
        let slots = RegisteredBufPool::new(
            prepared.pd(),
            PoolConfig {
                buffer_count: count,
                ..config.recv
            },
        )?;
        let mut receives = VecDeque::with_capacity(count);
        for _ in 0..count {
            let recv = op::Recv::new(slots.try_acquire()?);
            receives.push_back(prepared.try_submit(recv).map_err(post_error)?);
        }
        let qp = prepared.establish().await?;
        let sender = qp.clone();
        let receiver = qp.clone();
        let control = Arc::new(Control {
            qp,
            role,
            pool,
            life: Lifecycle::default(),
            reader: AtomicWaker::new(),
            writer: AtomicWaker::new(),
            state: Mutex::new(State {
                phase: Phase::Open,
                posting_send: false,
                sends: VecDeque::with_capacity(depths.send as usize),
                receives,
                readable: VecDeque::with_capacity(count),
                offset: 0,
                repost: Repost::Idle,
                peer_fin: false,
                peer_drained: false,
                invalid_receive: false,
                failure: None,
            }),
        });
        let driver = SendRecvDriver {
            control: control.clone(),
            closed: Box::pin(async move { sender.closed().await }),
            reason: None,
            retirement: Retirement::Pending(Box::pin(async move { receiver.retired().await })),
            done: false,
        };
        Ok((Self { control }, driver))
    }

    /// Request forced teardown. This does not establish DMA retirement.
    pub fn abort(&self) {
        self.control.abort();
    }

    /// Allow a supervisor to abort even while another task owns the stream.
    pub fn abort_handle(&self) -> StreamAbort {
        StreamAbort::new(&self.control)
    }

    fn poll_bytes(
        &mut self,
        cx: &mut Context<'_>,
        capacity: usize,
        copy: impl FnOnce(&[u8]),
    ) -> Poll<io::Result<usize>> {
        if capacity == 0 {
            return Poll::Ready(Ok(0));
        }
        let control = &self.control;
        control.reader.register(cx.waker());
        let mut state = control.state.lock().unwrap();
        if !control.life.aborted() {
            if matches!(state.repost, Repost::Posting | Repost::Deferred(_))
                || matches!(state.phase, Phase::PostingFin)
            {
                return Poll::Pending;
            }
            if matches!(state.phase, Phase::Open)
                && state.failure.is_none()
                && state.readable.is_empty()
                && !state.peer_fin
            {
                // The mutex is the collector claim. After sealing, only the
                // driver can replace the waker of a cancelled read.
                match state.collect_one(cx, control.role) {
                    Ok(false) => return Poll::Pending,
                    Ok(true) if state.peer_fin => {
                        drop(state);
                        control.life.progress.wake();
                        return Poll::Ready(Ok(0));
                    }
                    Ok(true) if state.readable.is_empty() => {
                        drop(state);
                        cx.waker().wake_by_ref();
                        return Poll::Pending;
                    }
                    Ok(true) => {}
                    Err(error) => {
                        control.fail(state, error);
                        return Poll::Ready(Err(io::ErrorKind::InvalidData.into()));
                    }
                }
            }
        }
        let Some(buf) = state.readable.front() else {
            if state.peer_fin {
                return Poll::Ready(Ok(0));
            }
            if control.life.aborted() {
                let kind = if control.qp.close_reason() == Some(CloseReason::PeerDisconnected) {
                    io::ErrorKind::UnexpectedEof
                } else {
                    io::ErrorKind::ConnectionAborted
                };
                return Poll::Ready(Err(kind.into()));
            }
            return Poll::Pending;
        };
        let len = buf.len();
        let n = capacity.min(len - state.offset);
        copy(&buf.as_slice()[state.offset..state.offset + n]);
        state.offset += n;
        if state.offset == len {
            if control.life.aborted() {
                state.repost = Repost::Stopped;
            }
            if let Some(slot) = state.consume() {
                drop(state);
                control.repost(slot);
            }
        }
        Poll::Ready(Ok(n))
    }

    fn poll_drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.control.writer.register(cx.waker());
        let state = self.control.state.lock().unwrap();
        if state.failure.is_some() || self.control.life.aborted() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if state.sends.is_empty() && !state.posting_send {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }

    fn poll_send(&mut self, cx: &mut Context<'_>, bufs: &[IoSlice<'_>]) -> Poll<io::Result<usize>> {
        if bufs.iter().all(|buf| buf.is_empty()) {
            return Poll::Ready(Ok(0));
        }
        let control = &self.control;
        let mut state = control.state.lock().unwrap();
        if !matches!(state.phase, Phase::Open)
            || state.failure.is_some()
            || control.life.aborted()
            || control.qp.close_reason().is_some()
        {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        state.posting_send = true;
        drop(state);
        let result = control.post(bufs);
        let mut state = control.state.lock().unwrap();
        state.posting_send = false;
        let idle = state.sends.is_empty();
        let resume = state.failure.is_some() || !matches!(state.phase, Phase::Open);
        let output = match result {
            Ok(Some((n, ticket))) => {
                state.sends.push_back(ticket);
                Poll::Ready(Ok(n))
            }
            Ok(None) => {
                // Only a blocked writer needs a capacity wake. The mutex
                // excludes collection, but abort can race registration.
                control.writer.register(cx.waker());
                if state.failure.is_some() || control.life.aborted() {
                    Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()))
                } else {
                    Poll::Pending
                }
            }
            Err(error) => {
                control.fail(state, error);
                return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
            }
        };
        drop(state);
        if resume || (idle && output.is_ready()) {
            control.life.progress.wake();
        }
        if idle && output.is_pending() {
            cx.waker().wake_by_ref();
        }
        output
    }

    fn poll_shutdown(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let control = &self.control;
        control.writer.register(cx.waker());
        let mut state = control.state.lock().unwrap();
        if state.failure.is_some() || control.life.aborted() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        match state.phase {
            Phase::Open => {
                state.phase = Phase::Sealed;
                drop(state);
                control.life.progress.wake();
                Poll::Pending
            }
            Phase::Sealed | Phase::PostingFin | Phase::FinPosted(_) => Poll::Pending,
            _ => Poll::Ready(Ok(())),
        }
    }
}

impl State {
    fn consume(&mut self) -> Option<RegisteredBuf> {
        let slot = self.readable.pop_front()?;
        self.offset = 0;
        if matches!(self.repost, Repost::Idle) {
            self.repost = Repost::Posting;
            Some(slot)
        } else {
            None
        }
    }

    // A flushed unused receive is not the end of the successful prefix.
    fn collect_one(&mut self, cx: &mut Context<'_>, role: StreamRole) -> Result<bool> {
        let Some(ticket) = self.receives.front_mut() else {
            return Ok(false);
        };
        let Poll::Ready((result, buf)) = Pin::new(ticket).poll(cx) else {
            return Ok(false);
        };
        self.receives.pop_front();
        if self.invalid_receive || flushed(&result) {
            return Ok(true);
        }
        if let Err(error) = self.apply_receive(role, result, buf) {
            self.invalid_receive = true;
            return Err(error);
        }
        Ok(true)
    }

    fn apply_receive(
        &mut self,
        role: StreamRole,
        result: Result<RecvEvent>,
        buf: RegisteredBuf,
    ) -> Result<()> {
        if !matches!(result?, RecvEvent::Message { imm: None, .. }) {
            return Err(Error::ConnectionFault("expected a plain SEND"));
        }
        if self.peer_fin {
            if role != StreamRole::Connector
                || self.peer_drained
                || buf.as_slice() != [DRAINED]
                || matches!(self.phase, Phase::Open | Phase::Sealed | Phase::PostingFin)
            {
                return Err(Error::ConnectionFault("unexpected SEND after FIN"));
            }
            self.peer_drained = true;
        } else if buf.is_empty() {
            self.peer_fin = true;
            // Data can consume every spare FIFO entry. If FIN took the last
            // one, reuse its buffer for DRAINED before allowing local FIN.
            self.repost = if role == StreamRole::Connector
                && self.receives.is_empty()
                && matches!(self.repost, Repost::Idle)
            {
                Repost::Deferred(buf)
            } else {
                Repost::Stopped
            };
        } else {
            self.readable.push_back(buf);
        }
        Ok(())
    }

    fn collect_sends(&mut self, cx: &mut Context<'_>) -> Result<()> {
        for _ in 0..BUDGET {
            let Some(ticket) = self.sends.front_mut() else {
                break;
            };
            let Poll::Ready((result, _)) = Pin::new(ticket).poll(cx) else {
                return Ok(());
            };
            self.sends.pop_front();
            result?;
        }
        if let Phase::FinPosted(ticket) | Phase::DrainedPosted(ticket) = &mut self.phase
            && let Poll::Ready((result, _)) = Pin::new(ticket).poll(cx)
        {
            result?;
            self.phase = if matches!(self.phase, Phase::FinPosted(_)) {
                Phase::FinSent
            } else {
                Phase::Closing
            };
        }
        Ok(())
    }
}

impl Control {
    fn stop(&self) {
        self.qp.abort();
        self.reader.wake();
        self.writer.wake();
    }

    // Internal QP abort flushes the RQ. Keep collecting unless interrupted
    // by the caller or terminal retirement failure rules out further dispatch.
    fn fail(&self, mut state: MutexGuard<'_, State>, error: Error) {
        let first = state.failure.is_none();
        state.failure.get_or_insert(error);
        if !matches!(state.repost, Repost::Posting) {
            state.repost = Repost::Stopped;
        }
        drop(state);
        if first {
            self.stop();
        } else {
            self.reader.wake();
        }
        self.life.progress.wake();
    }

    fn post(&self, bufs: &[IoSlice<'_>]) -> Result<Option<(usize, SendTicket)>> {
        let mut slot = match self.pool.try_acquire() {
            Ok(slot) => slot,
            Err(Error::WouldBlock) => return Ok(None),
            Err(error) => return Err(error),
        };
        let capacity = slot.capacity();
        let n = super::gather(&mut slot, bufs, capacity)?;
        match self.qp.try_submit(op::Send::new(slot)) {
            Ok(ticket) => Ok(Some((n, ticket))),
            Err(PostError::Rejected(Error::WouldBlock | Error::UncollectedResults, _)) => Ok(None),
            Err(error) => Err(post_error(error)),
        }
    }

    // Posting excludes both collectors until the accepted ticket is at the
    // FIFO tail. No mutex is held across verbs.
    fn repost(&self, slot: RegisteredBuf) {
        let posted = if self.qp.close_reason().is_none() {
            Some(self.qp.try_submit(op::Recv::new(slot)))
        } else {
            None
        };
        let mut state = self.state.lock().unwrap();
        let resume = !matches!(state.phase, Phase::Open) || state.failure.is_some();
        state.repost = match posted {
            Some(Ok(ticket)) => {
                state.receives.push_back(ticket);
                if state.peer_fin || state.failure.is_some() {
                    Repost::Stopped
                } else {
                    Repost::Idle
                }
            }
            Some(Err(PostError::Rejected(Error::WouldBlock, op))) if state.failure.is_none() => {
                Repost::Deferred(op.into_inner())
            }
            Some(Err(PostError::Rejected(Error::ConnectionFault(_), _)))
                if self.qp.is_closing() =>
            {
                Repost::Stopped
            }
            Some(Err(error)) => {
                state.repost = Repost::Stopped;
                self.fail(state, post_error(error));
                return;
            }
            None => Repost::Stopped,
        };
        let deferred = matches!(state.repost, Repost::Deferred(_));
        drop(state);
        if resume || deferred {
            self.life.progress.wake();
        }
    }
}

impl SendRecvDriver {
    /// Observe application drop, not write shutdown. The detached wait retains
    /// neither the driver nor the QP.
    pub fn released(&self) -> impl Future<Output = std::time::Instant> + Send + 'static + use<> {
        self.control.life.released()
    }

    fn turn(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let control = &self.control;
        control.life.progress.register(cx.waker());
        if self.reason.is_none()
            && let Poll::Ready(reason) = self.closed.as_mut().poll(cx)
        {
            self.reason = Some(reason);
        }
        let mut state = control.state.lock().unwrap();
        if control.life.is_released() && matches!(state.phase, Phase::Open) {
            state.phase = Phase::Sealed;
        }
        if control.life.aborted() {
            return Poll::Ready(Err(Error::ConnectionFault("SEND/RECV aborted")));
        }
        if state.failure.is_none() {
            let before = state.sends.len();
            let fin = matches!(state.phase, Phase::FinPosted(_));
            if let Err(error) = state.collect_sends(cx) {
                control.fail(state, error);
                return Poll::Pending;
            }
            let collected = before - state.sends.len();
            if collected > 0 || (fin && matches!(state.phase, Phase::FinSent)) {
                drop(state);
                control.writer.wake();
                if collected == BUDGET {
                    cx.waker().wake_by_ref();
                }
                state = control.state.lock().unwrap();
            }
            // Peer disconnect can overtake the acceptor's final DRAINED CQE.
            if let Some(reason) = self.reason
                && !matches!(
                    (control.role, reason, &state.phase),
                    (
                        StreamRole::Connector,
                        CloseReason::LocalClose,
                        Phase::Closing
                    ) | (
                        StreamRole::Acceptor,
                        CloseReason::PeerDisconnected,
                        Phase::DrainedPosted(_) | Phase::Closing
                    )
                )
            {
                control.fail(
                    state,
                    Error::ConnectionFault("unexpected SEND/RECV disconnect"),
                );
                return Poll::Pending;
            }
        }

        // A CQ failure can quarantine outstanding tickets without ever
        // completing them. Observe retirement even during an error drain.
        if self.reason.is_some()
            && let Retirement::Pending(wait) = &mut self.retirement
            && let Poll::Ready(result) = wait.as_mut().poll(cx)
        {
            match result {
                Ok(()) => self.retirement = Retirement::Retired,
                Err(error) => {
                    self.retirement = Retirement::Failed;
                    control.fail(state, error);
                    return Poll::Pending;
                }
            }
        }

        match state.repost {
            Repost::Posting => return Poll::Pending,
            Repost::Deferred(_) => {
                let Repost::Deferred(slot) = std::mem::replace(&mut state.repost, Repost::Posting)
                else {
                    unreachable!()
                };
                drop(state);
                control.repost(slot);
                control.reader.wake();
                state = control.state.lock().unwrap();
                if matches!(state.repost, Repost::Posting | Repost::Deferred(_)) {
                    return Poll::Pending;
                }
            }
            _ => {}
        }
        if matches!(state.phase, Phase::Open) && state.failure.is_none() && !state.peer_fin {
            return Poll::Pending;
        }

        // Inspect the entire ready prefix before authorizing FIN, including
        // a premature DRAINED behind data, a retry, or a budget boundary.
        let empty = state.readable.is_empty();
        let peer_fin = state.peer_fin;
        let mut collected = 0;
        while collected < BUDGET {
            match state.collect_one(cx, control.role) {
                Ok(false) => break,
                Ok(true) => collected += 1,
                Err(error) => {
                    control.fail(state, error);
                    return Poll::Pending;
                }
            }
        }
        let notify = (empty && !state.readable.is_empty()) || peer_fin != state.peer_fin;
        let result = if collected == BUDGET || matches!(state.repost, Repost::Deferred(_)) {
            drop(state);
            cx.waker().wake_by_ref();
            Poll::Pending
        } else if state.failure.is_some() {
            if matches!(self.retirement, Retirement::Failed) {
                // Only the ordered ready prefix was deliverable. Detaching
                // the remaining tickets does not release quarantined DMA.
                state.receives.clear();
            }
            let drained = state.receives.is_empty() && !state.posting_send;
            drop(state);
            if drained {
                Poll::Ready(Err(Error::ConnectionFault("SEND/RECV failed")))
            } else {
                Poll::Pending
            }
        } else {
            self.advance(cx, state)
        };
        if notify {
            control.reader.wake();
        }
        result
    }

    fn advance(&self, cx: &mut Context<'_>, mut state: MutexGuard<'_, State>) -> Poll<Result<()>> {
        let control = &self.control;
        if control.life.aborted() {
            return Poll::Ready(Err(Error::ConnectionFault("SEND/RECV aborted")));
        }
        match state.phase {
            Phase::Sealed if state.sends.is_empty() && !state.posting_send => {
                state.phase = Phase::PostingFin;
                drop(state);
                let result = control.post(&[]);
                let mut state = control.state.lock().unwrap();
                state.phase = match result {
                    Ok(Some((_, ticket))) => Phase::FinPosted(ticket),
                    Ok(None) => Phase::Sealed,
                    Err(error) => {
                        state.phase = Phase::Sealed;
                        control.fail(state, error);
                        return Poll::Pending;
                    }
                };
                drop(state);
                control.reader.wake();
                cx.waker().wake_by_ref();
            }
            Phase::FinSent if state.peer_fin && control.role == StreamRole::Acceptor => {
                drop(state);
                match control.post(&[IoSlice::new(&[DRAINED])]) {
                    Ok(Some((_, ticket))) => {
                        control.state.lock().unwrap().phase = Phase::DrainedPosted(ticket)
                    }
                    Ok(None) => {}
                    Err(error) => {
                        control.fail(control.state.lock().unwrap(), error);
                        return Poll::Pending;
                    }
                }
                cx.waker().wake_by_ref();
            }
            Phase::FinSent if state.peer_drained => {
                if control.qp.is_closing() {
                    control.fail(
                        state,
                        Error::ConnectionFault("expected DRAINED before disconnect"),
                    );
                    return Poll::Pending;
                }
                state.phase = Phase::Closing;
                drop(state);
                control.qp.request_close();
            }
            Phase::Closing
                if matches!(self.retirement, Retirement::Retired) && state.receives.is_empty() =>
            {
                if control.qp.cm_failed() {
                    return Poll::Ready(Err(Error::ConnectionFault(
                        "SEND/RECV CM teardown failed",
                    )));
                }
                return Poll::Ready(Ok(()));
            }
            _ => {}
        }
        Poll::Pending
    }

    fn discard(&self, cx: &mut Context<'_>) {
        for _ in 0..BUDGET {
            let mut state = self.control.state.lock().unwrap();
            if state.readable.is_empty()
                || matches!(state.repost, Repost::Posting | Repost::Deferred(_))
            {
                return;
            }
            if let Some(slot) = state.consume() {
                drop(state);
                self.control.repost(slot);
            }
        }
        cx.waker().wake_by_ref();
    }
}

impl Future for SendRecvDriver {
    type Output = Result<()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let result = self.turn(cx);
        if self.control.life.is_released() && !self.control.life.aborted() {
            self.discard(cx);
        }
        let result = ready!(result);
        self.done = true;
        let control = &self.control;
        if result.is_ok() && control.life.finish() {
            control.life.progress.take();
            return Poll::Ready(Ok(()));
        }
        control.life.abort();
        control.stop();
        let error = control
            .state
            .lock()
            .unwrap()
            .failure
            .take()
            .or(result.err());
        Poll::Ready(Err(
            error.unwrap_or(Error::ConnectionFault("SEND/RECV aborted"))
        ))
    }
}

impl Drop for SendRecvDriver {
    fn drop(&mut self) {
        if !self.done {
            self.control.life.abort();
            self.control.stop();
        }
    }
}

impl AsyncRead for SendRecvStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        self.poll_bytes(cx, buf.len(), |bytes| {
            buf[..bytes.len()].copy_from_slice(bytes)
        })
    }
}

impl AsyncWrite for SendRecvStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.poll_send(cx, &[IoSlice::new(buf)])
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.poll_send(cx, bufs)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_drain(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_shutdown(cx)
    }
}

#[cfg(feature = "tokio")]
impl tokio::io::AsyncRead for SendRecvStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.poll_bytes(cx, buf.remaining(), |bytes| buf.put_slice(bytes))
            .map_ok(|_| ())
    }
}

#[cfg(feature = "tokio")]
impl tokio::io::AsyncWrite for SendRecvStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write(self, cx, buf)
    }

    fn is_write_vectored(&self) -> bool {
        true
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write_vectored(self, cx, bufs)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_flush(self, cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_close(self, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "tokio")]
    use crate::v3::driver::tests::{listen_ephemeral, retry_addr_in_use};
    #[cfg(feature = "tokio")]
    use std::sync::atomic::{AtomicBool, Ordering};
    #[cfg(feature = "tokio")]
    use std::task::{Wake, Waker};

    #[cfg(feature = "tokio")]
    #[derive(Default)]
    struct Signal(AtomicBool);

    #[cfg(feature = "tokio")]
    impl Wake for Signal {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::Release);
        }
    }

    #[cfg(feature = "tokio")]
    fn registry(prepared: &PreparedQueuePair) -> crate::v3::registry::Registry {
        prepared.0.submitter.upgrade().unwrap().registry.clone()
    }

    // Capture test state from the same prepared QP that successfully connects.
    #[cfg(feature = "tokio")]
    async fn connect_inspected<T>(
        handle: &DriverHandle,
        addr: SocketAddr,
        config: SendRecvConfig,
        inspect: impl Fn(&PreparedQueuePair) -> T,
    ) -> Result<(SendRecvStream, SendRecvDriver, T)> {
        let role = StreamRole::Connector;
        let depths = config.queue_depths(role)?;
        retry_addr_in_use("v3 stream connect", || async {
            let prepared = handle.prepare_connect(addr, depths).await?;
            let state = inspect(&prepared);
            let (stream, driver) =
                SendRecvStream::establish(prepared, config, depths, role).await?;
            Ok((stream, driver, state))
        })
        .await
    }

    #[cfg(feature = "tokio")]
    async fn connect_stream(
        handle: &DriverHandle,
        addr: SocketAddr,
        config: SendRecvConfig,
    ) -> Result<(SendRecvStream, SendRecvDriver)> {
        retry_addr_in_use("v3 stream connect", || {
            SendRecvStream::connect(handle, addr, config)
        })
        .await
    }

    #[cfg(feature = "tokio")]
    #[test_log::test(tokio::test(flavor = "current_thread"))]
    async fn send_collection_wakes_only_a_blocked_writer() {
        use crate::v3::driver::tests::{CM_REMOVAL, cm_fixture};
        use crate::v3::{CompletionMode, RdmaDriver, TokioReactor};

        let device = require_rdma_device!(loopback);
        let _guard = CM_REMOVAL.lock().await;
        let (ctx, addr) = cm_fixture(&device);
        for mode in CompletionMode::TEST_MODES {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                let (handle, driver) = RdmaDriver::builder()
                    .reactor(TokioReactor)
                    .completion_mode(mode)
                    .build(ctx.clone())
                    .unwrap();
                let driver = tokio::spawn(driver.run());
                let listener = listen_ephemeral(&handle, addr.ip()).await;
                for config in [
                    SendRecvConfig::default(),
                    SendRecvConfig::for_depth(1).unwrap(),
                ] {
                    let ((mut client, mut connection), (peer, other)) = tokio::try_join!(
                        connect_stream(&handle, listener.local_addr(), config),
                        SendRecvStream::accept(&listener, config)
                    )
                    .unwrap();
                    let signal = Arc::new(Signal::default());
                    let waker = Waker::from(signal.clone());
                    for blocked in [false, true] {
                        // Pause collection, fill every slot, then optionally
                        // cancel one write while it waits for a free slot.
                        {
                            let mut cx = Context::from_waker(&waker);
                            for _ in 0..config.send.buffer_count {
                                assert!(matches!(
                                    Pin::new(&mut client).poll_write(&mut cx, b"x"),
                                    Poll::Ready(Ok(1))
                                ));
                            }
                            if blocked {
                                assert!(
                                    Pin::new(&mut client).poll_write(&mut cx, b"y").is_pending()
                                );
                            }
                        }
                        std::future::poll_fn(|cx| {
                            assert!(Pin::new(&mut connection).poll(cx).is_pending());
                            if client.control.state.lock().unwrap().sends.is_empty() {
                                Poll::Ready(())
                            } else {
                                Poll::Pending
                            }
                        })
                        .await;
                        assert_eq!(signal.0.swap(false, Ordering::AcqRel), blocked);
                        assert_eq!(client.control.pool.available(), config.send.buffer_count);
                    }
                    drop((client, peer));
                    tokio::try_join!(connection, other).unwrap();
                }
                handle.shutdown();
                driver.await.unwrap().unwrap();
            })
            .await
            .unwrap_or_else(|_| panic!("{mode:?} SEND collection timed out"));
        }
    }

    #[cfg(feature = "tokio")]
    #[test_log::test(tokio::test(flavor = "current_thread"))]
    async fn connector_fin_in_last_receive_leaves_room_for_drained() {
        use crate::v3::driver::tests::{CM_REMOVAL, cm_fixture};
        use crate::v3::{CompletionMode, RdmaDriver, TokioReactor};
        use futures::{AsyncReadExt, AsyncWriteExt, FutureExt};

        let device = require_rdma_device!(loopback);
        let _guard = CM_REMOVAL.lock().await;
        let (ctx, addr) = cm_fixture(&device);
        for mode in CompletionMode::TEST_MODES {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                let (handle, driver) = RdmaDriver::builder()
                    .reactor(TokioReactor)
                    .completion_mode(mode)
                    .build(ctx.clone())
                    .unwrap();
                let driver = tokio::spawn(driver.run());
                let listener = listen_ephemeral(&handle, addr.ip()).await;
                for (data_slots, release) in [(1, false), (1, true), (8, true)] {
                    let mut config = SendRecvConfig::default();
                    config.recv.buffer_count = data_slots;
                    let depths = config.queue_depths(StreamRole::Connector).unwrap();
                    let ((mut client, connection, registry), (mut peer, other)) = tokio::try_join!(
                        connect_inspected(&handle, listener.local_addr(), config, registry),
                        SendRecvStream::accept(&listener, config),
                    )
                    .unwrap();
                    let other = tokio::spawn(other);
                    let payload: Vec<_> = (0..depths.recv as u8 - 1).collect();
                    for byte in &payload {
                        peer.write_all(&[*byte]).await.unwrap();
                    }
                    peer.close().await.unwrap();
                    // Every local RECV, including FIN, is ready before takeover.
                    while registry.unresolved() != 0 {
                        tokio::task::yield_now().await;
                    }
                    let reader = if release {
                        drop(client);
                        None
                    } else {
                        assert!(client.close().now_or_never().is_none());
                        Some(client)
                    };
                    connection.await.unwrap();
                    other.await.unwrap().unwrap();
                    if let Some(mut reader) = reader {
                        let mut received = Vec::new();
                        reader.read_to_end(&mut received).await.unwrap();
                        assert_eq!(received, payload);
                    }
                }
                handle.shutdown();
                driver.await.unwrap().unwrap();
            })
            .await
            .unwrap_or_else(|_| panic!("{mode:?} DRAINED had no receive"));
        }
    }

    #[cfg(feature = "tokio")]
    #[test_log::test(tokio::test(flavor = "current_thread"))]
    async fn failed_send_drains_reply_even_when_receive_dispatch_is_delayed() {
        use crate::v3::driver::tests::{CM_REMOVAL, cm_fixture};
        use crate::v3::op::private::Direction;
        use crate::v3::{CompletionMode, RdmaDriver, TokioReactor};
        use crate::wc::WorkCompletion;
        use futures::{AsyncReadExt, AsyncWriteExt, FutureExt};

        let device = require_rdma_device!(loopback);
        let _guard = CM_REMOVAL.lock().await;
        let (ctx, addr) = cm_fixture(&device);
        for mode in CompletionMode::TEST_MODES {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                let build = || {
                    RdmaDriver::builder()
                        .reactor(TokioReactor)
                        .completion_mode(mode)
                        .build(ctx.clone())
                        .unwrap()
                };
                let (handle, driver) = build();
                let driver = tokio::spawn(driver.run());
                let listener = listen_ephemeral(&handle, addr.ip()).await;
                let config = SendRecvConfig::default();
                let depths = config.queue_depths(StreamRole::Connector).unwrap();
                #[derive(Clone, Copy, PartialEq)]
                enum Dispatch {
                    Ready,
                    Delayed,
                    Partial,
                    MissingFin,
                    Abort,
                    Quarantined,
                }
                use Dispatch::*;
                for schedule in [Ready, Delayed, Partial, MissingFin, Abort, Quarantined] {
                    let (local, progress) = build();
                    let mut progress = std::pin::pin!(progress.run());
                    let setup = async {
                        let ((stream, connection, (submitter, life)), peer) = tokio::try_join!(
                            connect_inspected(&local, listener.local_addr(), config, |prepared| {
                                (
                                    prepared.0.submitter.upgrade().unwrap(),
                                    prepared.0.life.clone(),
                                )
                            }),
                            listener.accept()
                        )
                        .unwrap();
                        (stream, connection, peer, submitter, life)
                    };
                    let (mut stream, mut connection, peer, submitter, life) = tokio::select! {
                        pair = setup => pair,
                        result = &mut progress => panic!("early local exit: {result:?}"),
                    };
                    // Pause the local CQ independently of the peer's SENDs.
                    assert!(stream.read(&mut [0]).now_or_never().is_none());
                    let buf = RegisteredBuf::register(peer.pd(), b"last".to_vec()).unwrap();
                    let (result, mut buf) = peer.send(buf).await;
                    result.unwrap();
                    if schedule == Partial {
                        let mut byte = [0];
                        tokio::select! {
                            result = stream.read_exact(&mut byte) => result.unwrap(),
                            result = &mut progress => panic!("early local exit: {result:?}"),
                        }
                        assert_eq!(&byte, b"l");
                    }
                    if schedule != MissingFin {
                        buf.set_len(0).unwrap();
                        peer.send(buf).await.0.unwrap();
                    }
                    if matches!(schedule, Ready | Quarantined) {
                        tokio::select! {
                            () = async {
                                while submitter.registry.unresolved() != depths.recv as usize - 2 {
                                    tokio::task::yield_now().await;
                                }
                            } => {}
                            result = &mut progress => panic!("early local exit: {result:?}"),
                        }
                    }

                    // Inject a failed SEND without a hardware WR.
                    let slot = stream.control.pool.try_acquire().unwrap();
                    let posting = submitter
                        .registry
                        .try_register(op::Send::new(slot))
                        .map_err(|(error, _)| error)
                        .unwrap();
                    let mut wc = WorkCompletion::default();
                    wc.inner.qp_num = submitter.registry.qp_num();
                    wc.inner.wr_id = posting.wr_id();
                    wc.inner.status = rdma_io_sys::IBV_WC_WR_FLUSH_ERR;
                    stream
                        .control
                        .state
                        .lock()
                        .unwrap()
                        .sends
                        .push_back(posting.posted().unwrap());
                    submitter.dispatch(Direction::Send, wc).unwrap();
                    drop(submitter);
                    assert!((&mut connection).now_or_never().is_none());
                    assert!(stream.flush().await.is_err());
                    assert!((&mut connection).now_or_never().is_none());
                    if matches!(schedule, Delayed | MissingFin | Abort) {
                        assert!(stream.read(&mut [0]).now_or_never().is_none());
                    }
                    let result = if schedule == Abort {
                        stream.abort();
                        assert!(stream.read(&mut [0]).await.is_err());
                        connection.await
                    } else if schedule == Quarantined {
                        // No further dispatch. Retirement failure must wake
                        // the drain without replacing the original SEND error.
                        let signal = Arc::new(Signal::default());
                        let waker = Waker::from(signal.clone());
                        assert!(
                            Pin::new(&mut connection)
                                .poll(&mut Context::from_waker(&waker))
                                .is_pending()
                        );
                        life.exports.fail_drain();
                        assert!(signal.0.load(Ordering::Acquire));
                        connection.await
                    } else {
                        tokio::select! {
                            result = connection => result,
                            result = &mut progress => panic!("early local exit: {result:?}"),
                        }
                    };
                    assert!(matches!(
                        result,
                        Err(Error::WorkCompletion {
                            status: rdma_io_sys::IBV_WC_WR_FLUSH_ERR,
                            ..
                        })
                    ));
                    if schedule != Abort {
                        let mut reply = Vec::new();
                        let fin = schedule != MissingFin;
                        assert_eq!(stream.read_to_end(&mut reply).await.is_ok(), fin);
                        assert_eq!(reply, &b"last"[usize::from(schedule == Partial)..]);
                        assert_eq!(stream.read(&mut [0]).await.is_ok(), fin);
                    }
                    local.shutdown();
                    progress.await.unwrap();
                    peer.retired().await.unwrap();
                }
                handle.shutdown();
                driver.await.unwrap().unwrap();
            })
            .await
            .unwrap_or_else(|_| panic!("{mode:?} failure drain timed out"));
        }
    }

    #[cfg(feature = "tokio")]
    #[test_log::test(tokio::test(flavor = "current_thread"))]
    async fn failed_retirement_drains_only_the_ready_receive_prefix() {
        use crate::v3::driver::tests::{CM_REMOVAL, cm_fixture};
        use crate::v3::{RdmaDriver, TokioReactor};
        use futures::{AsyncReadExt, FutureExt};

        let device = require_rdma_device!(loopback);
        let _guard = CM_REMOVAL.lock().await;
        let (ctx, addr) = cm_fixture(&device);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let (handle, driver) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .build(ctx)
                .unwrap();
            let mut progress = std::pin::pin!(driver.run());
            let setup = async {
                let listener = listen_ephemeral(&handle, addr.ip()).await;
                let mut config = SendRecvConfig::default();
                config.recv.buffer_count = BUDGET;
                config.recv.buffer_size = 1;
                let depths = config.queue_depths(StreamRole::Connector).unwrap();
                let ((stream, connection, (life, registry)), peer) = tokio::try_join!(
                    connect_inspected(&handle, listener.local_addr(), config, |prepared| {
                        (prepared.0.life.clone(), registry(prepared))
                    }),
                    listener.accept()
                )
                .unwrap();
                let mut buf = RegisteredBuf::register(peer.pd(), vec![7]).unwrap();
                for _ in 0..=BUDGET {
                    let (result, returned) = peer.send(buf).await;
                    result.unwrap();
                    buf = returned;
                }
                while registry.unresolved() != depths.recv as usize - BUDGET - 1 {
                    tokio::task::yield_now().await;
                }
                (stream, connection, peer, life)
            };
            let (mut stream, connection, peer, life) = tokio::select! {
                pair = setup => pair,
                result = &mut progress => panic!("early exit: {result:?}"),
            };
            // Model route loss with dispatch paused. Resume the real QPs
            // only for cleanup, rather than leaking a quarantined device QP.
            life.finish(CloseReason::CqFailure);
            life.exports.fail_drain();
            assert!(stream.control.qp.retired().await.is_err());
            assert!(connection.await.is_err());
            let mut bytes = Vec::new();
            assert!(stream.read_to_end(&mut bytes).await.is_err());
            assert_eq!(bytes, [7; BUDGET + 1]);
            assert!(matches!(stream.read(&mut [0]).now_or_never(), Some(Err(_))));
            peer.abort();
            handle.shutdown();
            progress.await.unwrap();
        })
        .await
        .expect("failed retirement stranded the reader or driver");
    }

    #[cfg(feature = "tokio")]
    #[test_log::test(tokio::test(flavor = "current_thread"))]
    async fn takeover_rejects_ready_drained_across_a_batch_boundary() {
        use crate::v3::driver::tests::{CM_REMOVAL, cm_fixture};
        use crate::v3::{CompletionMode, RdmaDriver, TokioReactor};
        use futures::{AsyncReadExt, AsyncWriteExt, FutureExt};

        let device = require_rdma_device!(loopback);
        let _guard = CM_REMOVAL.lock().await;
        let (ctx, addr) = cm_fixture(&device);
        for mode in CompletionMode::TEST_MODES {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                let (handle, driver) = RdmaDriver::builder()
                    .reactor(TokioReactor)
                    .completion_mode(mode)
                    .build(ctx.clone())
                    .unwrap();
                let driver = tokio::spawn(driver.run());
                let listener = listen_ephemeral(&handle, addr.ip()).await;
                let mut config = SendRecvConfig::default();
                config.recv.buffer_count = BUDGET;
                config.recv.buffer_size = 1;
                let ((mut stream, connection, registry), peer) = tokio::try_join!(
                    connect_inspected(&handle, listener.local_addr(), config, registry),
                    listener.accept()
                )
                .unwrap();
                let mut slot = RegisteredBuf::register(peer.pd(), vec![7]).unwrap();
                for _ in 0..BUDGET {
                    let (result, buf) = peer.send(slot).await;
                    result.unwrap();
                    slot = buf;
                }
                slot.set_len(0).unwrap();
                let (result, mut slot) = peer.send(slot).await;
                result.unwrap();
                slot.as_mut_slice()[0] = DRAINED;
                slot.set_len(1).unwrap();
                peer.send(slot).await.0.unwrap();
                // A peer SEND completion alone does not imply local dispatch.
                while registry.unresolved() != 1 {
                    tokio::task::yield_now().await;
                }
                assert!(stream.close().now_or_never().is_none());
                assert!(matches!(
                    connection.await,
                    Err(Error::ConnectionFault("unexpected SEND after FIN"))
                ));
                let mut bytes = Vec::new();
                stream.read_to_end(&mut bytes).await.unwrap();
                assert_eq!(bytes, [7; BUDGET]);
                peer.retired().await.unwrap();
                handle.shutdown();
                driver.await.unwrap().unwrap();
            })
            .await
            .unwrap_or_else(|_| panic!("{mode:?} takeover timed out"));
        }
    }

    #[test]
    fn pipeline_depth_must_fit_both_receive_windows() {
        let max = (i32::MAX as usize - 3) / 2;
        assert_eq!(
            SendRecvConfig::for_depth(max).unwrap().recv.buffer_count,
            max * 2
        );
        for depth in [0, max + 1, usize::MAX] {
            assert!(matches!(
                SendRecvConfig::for_depth(depth),
                Err(Error::InvalidArg(_))
            ));
        }
        let mut config = SendRecvConfig::default();
        config.recv.buffer_count = i32::MAX as usize - 2;
        assert!(config.queue_depths(StreamRole::Connector).is_err());
        assert_eq!(
            config.queue_depths(StreamRole::Acceptor).unwrap().recv,
            i32::MAX as u32
        );
    }

    #[cfg(feature = "tokio")]
    #[test_log::test(tokio::test(flavor = "current_thread"))]
    async fn release_deadline_allows_shared_cq_reuse_only_after_retirement() {
        use crate::v3::driver::tests::{CM_REMOVAL, cm_fixture};
        use crate::v3::{CompletionMode, RdmaDriver, TokioReactor};
        use futures::{AsyncReadExt, AsyncWriteExt, FutureExt};
        use std::time::Duration;

        let device = require_rdma_device!(loopback);
        let _guard = CM_REMOVAL.lock().await;
        let (ctx, addr) = cm_fixture(&device);
        tokio::time::timeout(Duration::from_secs(5), async {
            let config = SendRecvConfig::default();
            let depths = config.queue_depths(StreamRole::Connector).unwrap();
            let (client, local) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .completion_mode(CompletionMode::SharedFdSized(depths))
                .build(ctx.clone())
                .unwrap();
            let (server, remote) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .build(ctx)
                .unwrap();
            let local = tokio::spawn(local.run());
            let remote = tokio::spawn(remote.run());
            let listener = listen_ephemeral(&server, addr.ip()).await;
            let addr = listener.local_addr();
            let ((mut stream, mut connection), (mut peer, other)) = tokio::try_join!(
                connect_stream(&client, addr, config),
                SendRecvStream::accept(&listener, config),
            )
            .unwrap();
            let other = tokio::spawn(other);
            let qp = stream.control.qp.clone();
            let abort = stream.abort_handle();
            let released = connection.released();
            tokio::select! {
                result = stream.close() => result.unwrap(),
                result = &mut connection => panic!("early retirement: {result:?}"),
            }
            assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
            assert!(connection.released().now_or_never().is_none());
            drop(stream);
            let at = released.await;
            assert_eq!(connection.released().await, at);
            let prepare = || {
                retry_addr_in_use("v3 prepare connect", || {
                    client.prepare_connect(addr, depths)
                })
            };
            assert!(matches!(prepare().await, Err(Error::WouldBlock)));
            let deadline = tokio::time::Instant::from_std(at) + Duration::from_millis(10);
            assert!(
                tokio::time::timeout_at(deadline, &mut connection)
                    .await
                    .is_err()
            );
            assert!(abort.abort());
            assert!(connection.await.is_err());
            assert!(!abort.abort());
            qp.retired().await.unwrap();
            assert!(other.await.unwrap().is_err());
            drop(prepare().await.unwrap());
            client.shutdown();
            server.shutdown();
            local.await.unwrap().unwrap();
            remote.await.unwrap().unwrap();
        })
        .await
        .expect("released SEND/RECV did not relinquish shared CQ capacity");
    }

    #[cfg(feature = "tokio")]
    #[test_log::test(tokio::test(flavor = "current_thread"))]
    async fn abort_wakes_driver_after_close_without_waiting_for_retirement() {
        use crate::v3::driver::tests::{CM_REMOVAL, cm_fixture};
        use crate::v3::{CompletionMode, RdmaDriver, TokioReactor};
        use futures::{AsyncReadExt, AsyncWriteExt, FutureExt};

        let device = require_rdma_device!(loopback);
        let _guard = CM_REMOVAL.lock().await;
        let (ctx, addr) = cm_fixture(&device);
        for mode in CompletionMode::TEST_MODES {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                let (handle, driver) = RdmaDriver::builder()
                    .reactor(TokioReactor)
                    .completion_mode(mode)
                    .build(ctx.clone())
                    .unwrap();
                let driver = tokio::spawn(driver.run());
                let listener = listen_ephemeral(&handle, addr.ip()).await;
                let config = SendRecvConfig::default();
                // As in the export retirement test, hold the last verbs QP owner.
                let ((mut client, mut finish, last), (mut server, server_driver)) =
                    tokio::try_join!(
                        connect_inspected(&handle, listener.local_addr(), config, |prepared| {
                            prepared.0.submitter.upgrade().unwrap()
                        }),
                        SendRecvStream::accept(&listener, config)
                    )
                    .unwrap();
                assert!(client.close().now_or_never().is_none());
                assert!(server.close().now_or_never().is_none());
                let abort = client.abort_handle();
                let qp = client.control.qp.clone();
                tokio::select! {
                    result = &mut finish => panic!("retired with live owner: {result:?}"),
                    result = server_driver => result.unwrap(),
                }
                assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
                assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
                assert_eq!(qp.closed().await, CloseReason::LocalClose);
                let signal = Arc::new(Signal::default());
                let waker = Waker::from(signal.clone());
                assert!(
                    Pin::new(&mut finish)
                        .poll(&mut Context::from_waker(&waker))
                        .is_pending()
                );
                assert!(abort.abort());
                assert!(signal.0.load(Ordering::Acquire));
                assert!(finish.await.is_err());
                assert!(qp.retired().now_or_never().is_none());
                drop(last);
                qp.retired().await.unwrap();
                handle.shutdown();
                driver.await.unwrap().unwrap();
            })
            .await
            .unwrap();
        }
    }

    #[cfg(feature = "tokio")]
    #[test_log::test(tokio::test(flavor = "current_thread"))]
    async fn deferred_repost_precedes_the_next_message_and_stops_at_fin() {
        use crate::v3::driver::tests::{CM_REMOVAL, cm_fixture};
        use crate::v3::{CompletionMode, RdmaDriver, TokioReactor};
        use futures::{AsyncReadExt, AsyncWriteExt, FutureExt};
        use std::time::Duration;

        let device = require_rdma_device!(loopback);
        let _guard = CM_REMOVAL.lock().await;
        let (ctx, addr) = cm_fixture(&device);
        for mode in CompletionMode::TEST_MODES {
            tokio::time::timeout(Duration::from_secs(5), async {
                let build = || {
                    let (handle, driver) = RdmaDriver::builder()
                        .reactor(TokioReactor)
                        .completion_mode(mode)
                        .build(ctx.clone())
                        .unwrap();
                    (handle, tokio::spawn(driver.run()))
                };
                let (client, cp) = build();
                let (server, sp) = build();
                let listener = listen_ephemeral(&server, addr.ip()).await;
                let pool = PoolConfig {
                    buffer_size: 2,
                    buffer_count: 1,
                };
                let config = SendRecvConfig {
                    send: pool,
                    recv: pool,
                };
                for role in [StreamRole::Connector, StreamRole::Acceptor] {
                    let depths = config.queue_depths(role).unwrap();
                    let receiver = async {
                        if role == StreamRole::Connector {
                            return connect_inspected(
                                &client,
                                listener.local_addr(),
                                config,
                                registry,
                            )
                            .await;
                        }
                        let prepared = listener.prepare_accept(depths).await?;
                        let registry = registry(&prepared);
                        let (stream, driver) =
                            SendRecvStream::establish(prepared, config, depths, role).await?;
                        Ok((stream, driver, registry))
                    };
                    let sender = async {
                        match role {
                            StreamRole::Connector => {
                                SendRecvStream::accept(&listener, config).await
                            }
                            StreamRole::Acceptor => {
                                connect_stream(&client, listener.local_addr(), config).await
                            }
                        }
                    };
                    let ((mut receiver, mut inbound, registry), (mut sender, outbound)) =
                        tokio::try_join!(receiver, sender).unwrap();
                    let outbound = tokio::spawn(outbound);
                    tokio::select! {
                        result = receiver.close() => result.unwrap(),
                        result = &mut inbound => panic!("early exit: {result:?}"),
                    }
                    let mut byte = [0];
                    let posted = sender.control.state.lock().unwrap().receives.len();
                    assert_eq!(sender.read(&mut byte).await.unwrap(), 0);
                    assert_eq!(
                        sender.control.state.lock().unwrap().receives.len(),
                        posted - 1
                    );
                    sender.write_all(b"ab").await.unwrap();
                    tokio::select! {
                        result = receiver.read_exact(&mut byte) => result.unwrap(),
                        result = &mut inbound => panic!("early exit: {result:?}"),
                    }
                    assert_eq!(byte, [b'a']);

                    // Hold the one free operation slot without posting a hardware WR.
                    let buf = RegisteredBuf::register(receiver.control.qp.pd(), vec![0]).unwrap();
                    let hold = registry
                        .try_register(op::Recv::new(buf))
                        .map_err(|(e, _)| e)
                        .unwrap();
                    receiver.read_exact(&mut byte).await.unwrap();
                    assert_eq!(byte, [b'b']);
                    assert!(matches!(
                        receiver.control.state.lock().unwrap().repost,
                        Repost::Deferred(_)
                    ));
                    sender.write_all(b"cd").await.unwrap();
                    sender.close().await.unwrap();
                    if sender.control.role == StreamRole::Acceptor {
                        // Require even DRAINED to complete before retrying the repost.
                        while !matches!(sender.control.state.lock().unwrap().phase, Phase::Closing)
                        {
                            assert!(!outbound.is_finished());
                            tokio::task::yield_now().await;
                        }
                    }
                    for _ in 0..2 {
                        assert!((&mut inbound).now_or_never().is_none());
                        assert!(receiver.read(&mut byte).now_or_never().is_none());
                        assert_eq!(
                            receiver.control.state.lock().unwrap().receives.len(),
                            depths.recv as usize - 1
                        );
                    }
                    drop(hold.unposted().unwrap());
                    inbound.await.unwrap();
                    outbound.await.unwrap().unwrap();
                    let mut tail = Vec::new();
                    receiver.read_to_end(&mut tail).await.unwrap();
                    assert_eq!(tail, b"cd");
                    assert!(matches!(
                        receiver.control.state.lock().unwrap().repost,
                        Repost::Stopped
                    ));
                }
                client.shutdown();
                server.shutdown();
                cp.await.unwrap().unwrap();
                sp.await.unwrap().unwrap();
            })
            .await
            .unwrap_or_else(|_| panic!("{mode:?} deferred receive timed out"));
        }
    }
}
