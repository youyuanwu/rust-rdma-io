//! Common live ring I/O. Only the sender ledger differs in shared state.
#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::io::{self, IoSlice};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};

use futures::future::{BoxFuture, Either, select};
use futures::task::AtomicWaker;

use super::lifecycle::Lifecycle;
use super::ring::{
    READY, ReadFeedback, ReceiveRing, RingMarker, RingProtocol, RingWrite, TOKEN_SIZE,
};
use super::{StreamRole, flushed, post_error};
use crate::v3::registry::{Lane, LaneKey};
use crate::v3::{
    CloseReason, ExportedWords, PoolConfig, PostError, PreparedQueuePair, QueuePair, RdmaBuf,
    RdmaBufMut, RecvEvent, RegisteredBuf, RegisteredBufPool, RegisteredSlice, RemoteRegion,
    SharedExport, Submitted, op,
};
use crate::{Error, Result};

type Receive = op::Recv<RegisteredBuf>;
type Write = op::Write<RegisteredBuf>;

pub(super) struct Receives {
    pub lane: Lane<Receive>,
    pub keys: VecDeque<LaneKey<Receive>>,
}

pub(super) fn prepost(
    prepared: &PreparedQueuePair,
    depth: usize,
) -> Result<(Submitted<Receive>, Receives)> {
    let token = RegisteredBuf::register(prepared.pd(), vec![0; TOKEN_SIZE])?;
    let token = prepared
        .try_submit(op::Recv::new(token))
        .map_err(post_error)?;
    Ok((token, prepost_notifications(prepared, depth)?))
}

pub(super) fn prepost_notifications(
    prepared: &PreparedQueuePair,
    depth: usize,
) -> Result<Receives> {
    let slots = RegisteredBufPool::new(
        prepared.pd(),
        PoolConfig {
            buffer_size: 1,
            buffer_count: depth,
        },
    )?;
    let lane = prepared.recv_lane(depth)?;
    let mut keys = VecDeque::with_capacity(depth);
    for _ in 0..depth {
        keys.push_back(
            prepared
                .prepost_lane(&lane, op::Recv::new(slots.try_acquire()?))
                .map_err(post_error)?,
        );
    }
    Ok(Receives { lane, keys })
}

pub(super) async fn exchange(
    qp: &QueuePair,
    token: Submitted<Receive>,
    bytes: [u8; TOKEN_SIZE],
) -> Result<RegisteredBuf> {
    let send = RegisteredBuf::register(qp.pd(), bytes.to_vec())?;
    let exchange = async {
        qp.send(send).await.0?;
        let (event, token) = token.await;
        if event?
            != (RecvEvent::Message {
                len: TOKEN_SIZE,
                imm: None,
            })
        {
            return Err(Error::ConnectionFault("expected plain ring token SEND"));
        }
        Ok(token)
    };
    // A quarantined WR may never return its buffer. Dropping the waiter
    // detaches it without releasing the registration still owned by the QP.
    match select(std::pin::pin!(exchange), std::pin::pin!(qp.closed())).await {
        Either::Left((result, _)) => result,
        Either::Right((_, _)) => Err(Error::ConnectionFault(
            "connection closed during ring setup",
        )),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Status {
    Active,
    DrainingFailure,
    Retired,
    Failed,
}

pub(super) struct State<T> {
    pub tx: Option<T>,
    pub waiting_for_tx: bool,
    pub rx: ReceiveRing,
    pub sealed: bool,
    fin_sent: bool,
    peer_fin: bool,
    eof: bool,
    writes: VecDeque<LaneKey<Write>>,
    status: Status,
}

pub(super) struct Shared<T> {
    pub qp: QueuePair,
    write_lane: Lane<Write>,
    grant: SharedExport,
    control: ExportedWords,
    protocol: RingProtocol,
    pub state: Mutex<State<T>>,
    reader: AtomicWaker,
    pub writer: AtomicWaker,
    pub life: Lifecycle,
}

impl<T: Send> super::AbortTarget for Shared<T> {
    fn abort(&self) {
        self.abort();
    }
}

impl<T> Shared<T> {
    pub fn new(
        qp: QueuePair,
        grant: SharedExport,
        control: ExportedWords,
        protocol: RingProtocol,
        tx: T,
        rx: ReceiveRing,
        depth: usize,
    ) -> Result<Arc<Self>> {
        Ok(Arc::new(Self {
            write_lane: qp.write_lane(depth)?,
            qp,
            grant,
            control,
            protocol,
            state: Mutex::new(State {
                tx: Some(tx),
                waiting_for_tx: false,
                rx,
                sealed: false,
                fin_sent: false,
                peer_fin: false,
                eof: false,
                writes: VecDeque::with_capacity(depth),
                status: Status::Active,
            }),
            reader: AtomicWaker::new(),
            writer: AtomicWaker::new(),
            life: Lifecycle::default(),
        }))
    }

    pub fn abort(&self) {
        let mut state = self.state.lock().unwrap();
        if matches!(state.status, Status::Retired | Status::Failed) {
            return;
        }
        state.status = Status::Failed;
        drop(state);
        self.life.abort();
        self.qp.abort();
        self.reader.wake();
        self.writer.wake();
    }

    pub fn complete(&self, result: Result<()>) -> Result<()> {
        if result.is_err() {
            self.abort();
            return result;
        }
        let mut state = self.state.lock().unwrap();
        if state.status == Status::Failed || !self.life.finish() {
            drop(state);
            self.abort();
            return Err(Error::ConnectionFault("ring aborted during retirement"));
        }
        state.status = Status::Retired;
        drop(state);
        self.writer.wake();
        Ok(())
    }

    // Keep the ledger exclusive across synchronous posting without holding
    // the state mutex over verbs. A racing head READ post also takes it.
    pub fn begin_post(&self, cx: &mut Context<'_>) -> Poll<io::Result<(T, usize)>> {
        let mut state = self.state.lock().unwrap();
        if state.status != Status::Active || state.sealed {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        let Some(tx) = state.tx.take() else {
            drop(state);
            cx.waker().wake_by_ref();
            return Poll::Pending;
        };
        Poll::Ready(Ok((tx, state.writes.len())))
    }

    pub fn post_write(
        &self,
        mut slot: RegisteredBuf,
        bufs: &[IoSlice<'_>],
        remote: RemoteRegion,
        wr: RingWrite,
    ) -> Result<()> {
        super::gather(&mut slot, bufs, wr.payload_len())?;
        let op = op::Write::with_imm(slot, remote, wr.offset(), wr.immediate());
        let key = match self.qp.try_submit_lane(&self.write_lane, op) {
            Ok(key) => key,
            // Roll back only this unposted record. Preserve accepted padding
            // and allow the receive side to finish draining.
            Err(PostError::Rejected(Error::ConnectionFault(_), _)) if self.qp.is_closing() => {
                return Err(Error::WouldBlock);
            }
            Err(error) => return Err(post_error(error)),
        };
        self.state.lock().unwrap().writes.push_back(key);
        Ok(())
    }

    pub fn end_post(
        &self,
        cx: &mut Context<'_>,
        tx: T,
        attempted: bool,
        wake: bool,
        result: Result<usize>,
    ) -> Poll<io::Result<usize>> {
        let mut state = self.state.lock().unwrap();
        state.tx = Some(tx);
        let pending = !state.writes.is_empty();
        let resume = std::mem::take(&mut state.waiting_for_tx);
        drop(state);
        if wake || resume {
            self.life.progress.wake();
        }
        match result {
            Ok(n) => Poll::Ready(Ok(n)),
            Err(Error::WouldBlock) if self.qp.is_closing() => {
                Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()))
            }
            Err(Error::WouldBlock) => {
                if attempted && !pending {
                    cx.waker().wake_by_ref();
                }
                Poll::Pending
            }
            Err(error) => {
                self.abort();
                Poll::Ready(Err(io::Error::other(error)))
            }
        }
    }

    // Serialize publication with consumption and reposting so a delayed
    // publisher cannot overwrite a newer head with an older sample.
    fn publish_head(&self, rx: &ReceiveRing) {
        if self.protocol == RingProtocol::Read {
            self.control
                .store(ReadFeedback::HEAD_WORD, u32::from_ne_bytes(rx.head_bytes()))
                .expect("word registrations are nonempty");
        }
    }

    pub fn on_write(&self, event: RecvEvent, reposted: bool) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        let before = state.rx.credits();
        let id = state.rx.on_write(event)?;
        if reposted {
            state.rx.reposted(id)?;
            if self.protocol == RingProtocol::Read {
                self.control
                    .store(ReadFeedback::REPOST_WORD, state.rx.reposts())?;
            }
        }
        if state.rx.credits() != before {
            self.publish_head(&state.rx);
        }
        drop(state);
        self.reader.wake();
        Ok(())
    }

    pub fn poll_bytes<'a>(
        &self,
        cx: &mut Context<'_>,
        capacity: usize,
        destination: impl FnOnce(usize) -> &'a mut [u8],
    ) -> Poll<io::Result<usize>> {
        if capacity == 0 {
            return Poll::Ready(Ok(0));
        }
        self.reader.register(cx.waker());
        let mut state = self.state.lock().unwrap();
        if state.eof {
            return Poll::Ready(Ok(0));
        }
        let before = state.rx.credits();
        match state.rx.read_prefix(capacity, |offset, n| {
            self.grant.read_into(offset, destination(n))
        }) {
            Ok(n) => {
                if state.rx.credits() != before {
                    self.publish_head(&state.rx);
                    drop(state);
                    if self.protocol == RingProtocol::Credit {
                        self.life.progress.wake();
                    }
                }
                Poll::Ready(Ok(n))
            }
            Err(Error::WouldBlock) if state.peer_fin => {
                state.eof = true;
                Poll::Ready(Ok(0))
            }
            Err(Error::WouldBlock) if state.status == Status::Failed => {
                let kind = if self.qp.close_reason() == Some(CloseReason::PeerDisconnected) {
                    io::ErrorKind::UnexpectedEof
                } else {
                    io::ErrorKind::ConnectionAborted
                };
                Poll::Ready(Err(kind.into()))
            }
            Err(Error::WouldBlock) => Poll::Pending,
            Err(error) => {
                drop(state);
                self.abort();
                Poll::Ready(Err(io::Error::other(error)))
            }
        }
    }

    pub fn poll_flush(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.writer.register(cx.waker());
        let state = self.state.lock().unwrap();
        if matches!(state.status, Status::Failed | Status::DrainingFailure) {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if state.writes.is_empty() {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }

    pub fn poll_close(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.writer.register(cx.waker());
        let mut state = self.state.lock().unwrap();
        if matches!(state.status, Status::Failed | Status::DrainingFailure) {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if state.fin_sent {
            return Poll::Ready(Ok(()));
        }
        if !state.sealed {
            state.sealed = true;
            drop(state);
            self.life.progress.wake();
        }
        Poll::Pending
    }

    pub fn collect_writes(&self, cx: &mut Context<'_>) -> Result<bool> {
        let mut state = self.state.lock().unwrap();
        if state.status == Status::Failed {
            return Err(Error::ConnectionFault("ring aborted"));
        }
        let mut more = false;
        // Release abandons the reader, unlike directional write shutdown.
        // Reclaim a bounded prefix each turn, including newly arrived records.
        if self.life.is_released() {
            if self.life.aborted() {
                return Err(Error::ConnectionFault("ring aborted during release"));
            }
            const DISCARD_BUDGET: usize = 32;
            state.sealed = true;
            let before = state.rx.credits();
            let mut discarded = 0;
            while discarded < DISCARD_BUDGET && state.rx.discard_record() {
                discarded += 1;
            }
            if state.rx.credits() != before {
                self.publish_head(&state.rx);
            }
            more = discarded == DISCARD_BUDGET;
        }
        let before = state.writes.len();
        while !state.writes.is_empty() {
            let Poll::Ready((result, _)) = self.write_lane.poll_front(&mut state.writes, cx) else {
                break;
            };
            result?;
        }
        // Admission and the sender ledger must both be quiescent before FIN.
        if state.sealed && state.tx.is_none() {
            state.waiting_for_tx = true;
        }
        let drained = state.sealed && state.tx.is_some() && state.writes.is_empty();
        let completed = state.writes.len() != before;
        drop(state);
        if more {
            cx.waker().wake_by_ref();
        }
        if completed {
            self.writer.wake();
        }
        Ok(drained)
    }
}

enum Shutdown {
    Data,
    Fin(Submitted<op::Send<RegisteredBuf>>),
    FinSent,
    Drained(Submitted<op::Send<RegisteredBuf>>),
    DrainedSent,
    Probe(Submitted<op::Read<RegisteredSlice>>),
    Closing,
}

pub(super) struct Notifications {
    receives: Receives,
    repost: Option<(RecvEvent, RegisteredBuf)>,
    deferred: Option<RecvEvent>,
    role: StreamRole,
    remote_control: RemoteRegion,
    token: Option<RegisteredBuf>,
    shutdown: Shutdown,
    pub peer_fin: bool,
    peer_drained: bool,
    send_error: Option<Error>,
    retirement: BoxFuture<'static, Result<()>>,
    retired: bool,
}

impl Notifications {
    #[cfg(all(test, feature = "tokio"))]
    pub(super) async fn defer_next_repost(&mut self) {
        let (event, slot) =
            std::future::poll_fn(|cx| self.receives.lane.poll_front(&mut self.receives.keys, cx))
                .await;
        self.repost = Some((event.unwrap(), slot));
    }

    pub fn new(
        qp: &QueuePair,
        receives: Receives,
        role: StreamRole,
        remote_control: RemoteRegion,
        token: RegisteredBuf,
    ) -> Self {
        let observer = qp.clone();
        Self {
            receives,
            repost: None,
            deferred: None,
            role,
            remote_control,
            token: Some(token),
            shutdown: Shutdown::Data,
            peer_fin: false,
            peer_drained: false,
            send_error: None,
            retired: false,
            retirement: Box::pin(async move {
                match observer.closed().await {
                    CloseReason::PeerDisconnected | CloseReason::LocalClose => {
                        observer.retired().await
                    }
                    _ => Err(Error::ConnectionFault("ring connection failed")),
                }
            }),
        }
    }

    pub fn poll_receives<T>(
        &mut self,
        shared: &Shared<T>,
        cx: &mut Context<'_>,
        apply: impl FnMut(RecvEvent, bool) -> Result<bool>,
    ) -> Poll<Result<()>> {
        shared.life.progress.register(cx.waker());
        if shared.life.aborted() {
            return Poll::Ready(Err(self
                .send_error
                .take()
                .unwrap_or(Error::ConnectionFault("ring aborted"))));
        }
        // Apply the ordered RQ before reporting an outbound or CM failure.
        let received = self.drain(shared, cx, apply);
        if let Err(error) = received {
            return Poll::Ready(Err(self.send_error.take().unwrap_or(error)));
        }
        if !self.retired
            && let Poll::Ready(result) = self.retirement.as_mut().poll(cx)
        {
            if let Err(error) = result {
                return Poll::Ready(Err(self.send_error.take().unwrap_or(error)));
            }
            self.retired = true;
        }
        if self.send_error.is_some() {
            if !self.receives_drained() && shared.state.lock().unwrap().status != Status::Failed {
                return Poll::Pending;
            }
            return Poll::Ready(Err(self.send_error.take().unwrap()));
        }
        Poll::Ready(Ok(()))
    }

    fn receives_drained(&self) -> bool {
        self.receives.keys.is_empty() && self.repost.is_none() && self.deferred.is_none()
    }

    // An SQ failure ends writes immediately, but the driver may still dispatch
    // successful data and FIN on the RQ. Keep the original error for progress.
    pub fn fail_send<T>(
        &mut self,
        shared: &Shared<T>,
        cx: &mut Context<'_>,
        error: Error,
    ) -> Poll<Result<()>> {
        if self.receives_drained() {
            return Poll::Ready(Err(error));
        }
        let mut state = shared.state.lock().unwrap();
        if state.status != Status::Active {
            return Poll::Ready(Err(error));
        }
        state.status = Status::DrainingFailure;
        drop(state);
        self.send_error = Some(error);
        shared.qp.abort();
        shared.writer.wake();
        if !self.retired {
            let qp = shared.qp.clone();
            self.retirement = Box::pin(async move { qp.retired().await });
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }

    // Repost ordinary notifications before applying them. Each marker has
    // its own extra receive budget and is never reposted.
    fn drain<T>(
        &mut self,
        shared: &Shared<T>,
        cx: &mut Context<'_>,
        mut apply: impl FnMut(RecvEvent, bool) -> Result<bool>,
    ) -> Result<()> {
        let qp = &shared.qp;
        if let Some(event) = self.deferred {
            if !apply(event, false)? {
                return Ok(());
            }
            self.deferred = None;
        }
        let budget = self.receives.keys.len() + usize::from(self.repost.is_some());
        for _ in 0..budget {
            let (event, slot) = if let Some(pending) = self.repost.take() {
                pending
            } else {
                let Poll::Ready((result, slot)) =
                    self.receives.lane.poll_front(&mut self.receives.keys, cx)
                else {
                    return Ok(());
                };
                if flushed(&result) {
                    continue;
                }
                (result?, slot)
            };
            if self.peer_drained || (self.peer_fin && shared.protocol == RingProtocol::Read) {
                return Err(Error::ConnectionFault("message after final ring marker"));
            }
            match event {
                RecvEvent::Message { imm: None, .. } => {
                    match shared.protocol.decode_marker(slot.as_slice())? {
                        RingMarker::Fin if !self.peer_fin => {
                            self.peer_fin = true;
                            shared.state.lock().unwrap().peer_fin = true;
                            shared.reader.wake();
                        }
                        RingMarker::Drained
                            if self.peer_fin && !matches!(self.shutdown, Shutdown::Data) =>
                        {
                            self.peer_drained = true;
                        }
                        _ => {
                            return Err(Error::ConnectionFault(
                                "invalid or out-of-order ring marker",
                            ));
                        }
                    }
                    continue;
                }
                RecvEvent::RemoteWrite { .. } if self.peer_fin => {
                    return Err(Error::ConnectionFault("ring WRITE after FIN"));
                }
                _ => {}
            }
            let reposted = if qp.is_closing() {
                false
            } else {
                match qp.try_submit_lane(&self.receives.lane, op::Recv::new(slot)) {
                    Ok(key) => {
                        self.receives.keys.push_back(key);
                        true
                    }
                    Err(PostError::Rejected(Error::WouldBlock, op)) => {
                        self.repost = Some((event, op.into_inner()));
                        cx.waker().wake_by_ref();
                        return Ok(());
                    }
                    Err(PostError::Rejected(Error::ConnectionFault(_), _)) if qp.is_closing() => {
                        false
                    }
                    Err(error) => return Err(post_error(error)),
                }
            };
            if !apply(event, reposted)? {
                self.deferred = Some(event);
                return Ok(());
            }
        }
        if !self.receives.keys.is_empty() {
            cx.waker().wake_by_ref();
        }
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

    pub fn poll_shutdown<T>(
        &mut self,
        shared: &Shared<T>,
        cx: &mut Context<'_>,
        can_send_fin: bool,
        credits_drained: bool,
    ) -> Poll<Result<()>> {
        let qp = &shared.qp;
        if matches!(self.shutdown, Shutdown::Closing) {
            if !self.retired || !self.receives_drained() {
                return Poll::Pending;
            }
            let expected = match self.role {
                StreamRole::Connector => CloseReason::LocalClose,
                StreamRole::Acceptor => CloseReason::PeerDisconnected,
            };
            return if qp.cm_failed() {
                Poll::Ready(Err(Error::ConnectionFault("ring CM teardown failed")))
            } else if qp.close_reason() == Some(expected) {
                Poll::Ready(Ok(()))
            } else {
                Poll::Ready(Err(Error::ConnectionFault("unexpected ring disconnect")))
            };
        }
        if qp.close_reason().is_some() {
            // Let the driver dispatch any remaining ordered receives.
            if !self.retired || !self.receives_drained() {
                return Poll::Pending;
            }
            return Poll::Ready(Err(Error::ConnectionFault(
                "disconnect before ring barrier",
            )));
        }
        match &mut self.shutdown {
            Shutdown::Data => {
                // A deferred credit can hide an already-dispatched premature
                // DRAINED. Check the FIFO behind it before accepting local FIN.
                if can_send_fin && self.repost.is_none() && self.deferred.is_none() {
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
        if !self.peer_fin || !credits_drained || self.deferred.is_some() {
            return Poll::Pending;
        }
        if shared.protocol == RingProtocol::Credit {
            if matches!(self.shutdown, Shutdown::FinSent) {
                self.post_marker(qp, cx, RingMarker::Drained)?;
                return Poll::Pending;
            }
            if !self.peer_drained {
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
