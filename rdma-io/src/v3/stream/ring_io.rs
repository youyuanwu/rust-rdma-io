//! Common live ring I/O. Only the sender ledger differs in shared state.
#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::io::{self, IoSlice};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};

use futures::future::{BoxFuture, Either, select};
use futures::task::AtomicWaker;

use super::ring::{ReceiveRing, RingWrite, TOKEN_SIZE};
use crate::v3::{
    CloseReason, ExportedWords, PoolConfig, PostError, PreparedQueuePair, QueuePair, RecvEvent,
    RegisteredBuf, RegisteredBufPool, RemoteRegion, SharedExport, Submitted, op,
};
use crate::{Error, Result};

type Receive = Submitted<op::Recv<RegisteredBuf>>;
type Write = Submitted<op::Write<RegisteredBuf>>;

pub(super) fn post_error<T>(error: PostError<T>) -> Error {
    match error {
        PostError::Rejected(error, _) | PostError::Fault(error) => error,
    }
}

pub(super) fn flushed<T>(result: &Result<T>) -> bool {
    matches!(
        result,
        Err(Error::WorkCompletion {
            status: rdma_io_sys::IBV_WC_WR_FLUSH_ERR,
            ..
        })
    )
}

pub(super) fn prepost(
    prepared: &PreparedQueuePair,
    depth: usize,
) -> Result<(Receive, VecDeque<Receive>)> {
    let pd = prepared.pd();
    let slots = RegisteredBufPool::new(
        pd,
        PoolConfig {
            buffer_size: 1,
            buffer_count: depth,
        },
    )?;
    let token = RegisteredBuf::register(pd, vec![0; TOKEN_SIZE])?;
    let token = prepared
        .try_submit(op::Recv::new(token))
        .map_err(post_error)?;
    let mut receives = VecDeque::with_capacity(depth);
    for _ in 0..depth {
        receives.push_back(
            prepared
                .try_submit(op::Recv::new(slots.try_acquire()?))
                .map_err(post_error)?,
        );
    }
    Ok((token, receives))
}

pub(super) async fn exchange(
    qp: &QueuePair,
    token: Receive,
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
    Eof,
    Failed,
}

pub(super) struct State<T> {
    pub tx: Option<T>,
    pub waiting_for_tx: bool,
    pub rx: ReceiveRing,
    writes: VecDeque<Write>,
    status: Status,
}

pub(super) struct Shared<T> {
    pub qp: QueuePair,
    grant: SharedExport,
    head: Option<ExportedWords>,
    pub state: Mutex<State<T>>,
    reader: AtomicWaker,
    pub writer: AtomicWaker,
    pub progress: AtomicWaker,
}

impl<T> Shared<T> {
    pub fn new(
        qp: QueuePair,
        grant: SharedExport,
        head: Option<ExportedWords>,
        tx: T,
        rx: ReceiveRing,
        depth: usize,
    ) -> Arc<Self> {
        Arc::new(Self {
            qp,
            grant,
            head,
            state: Mutex::new(State {
                tx: Some(tx),
                waiting_for_tx: false,
                rx,
                writes: VecDeque::with_capacity(depth),
                status: Status::Active,
            }),
            reader: AtomicWaker::new(),
            writer: AtomicWaker::new(),
            progress: AtomicWaker::new(),
        })
    }

    pub fn finish(&self, status: Status) {
        let mut state = self.state.lock().unwrap();
        if state.status != Status::Active {
            return;
        }
        state.status = status;
        drop(state);
        if status == Status::Failed {
            self.qp.abort();
        }
        self.reader.wake();
        self.writer.wake();
        self.progress.wake();
    }

    // Keep the ledger exclusive across synchronous posting without holding
    // the state mutex over verbs. A racing head READ post also takes it.
    pub fn begin_post(&self, cx: &mut Context<'_>) -> Poll<io::Result<(T, usize)>> {
        let mut state = self.state.lock().unwrap();
        if state.status != Status::Active {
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
        let ticket = match self.qp.try_submit(op) {
            Ok(ticket) => ticket,
            // Roll back only this unposted record. Preserve accepted padding
            // and allow the receive side to finish draining.
            Err(PostError::Rejected(Error::ConnectionFault(_), _)) if self.qp.is_closing() => {
                return Err(Error::WouldBlock);
            }
            Err(error) => return Err(post_error(error)),
        };
        self.state.lock().unwrap().writes.push_back(ticket);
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
            self.progress.wake();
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
                self.finish(Status::Failed);
                Poll::Ready(Err(io::Error::other(error)))
            }
        }
    }

    // Serialize publication with consumption and reposting so a delayed
    // publisher cannot overwrite a newer head with an older sample.
    fn publish_head(&self, rx: &ReceiveRing) {
        if let Some(head) = &self.head {
            head.store(0, u32::from_ne_bytes(rx.head_bytes()))
                .expect("word registrations are nonempty");
        }
    }

    pub fn on_write(&self, event: RecvEvent, reposted: bool) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        let before = state.rx.credits();
        let id = state.rx.on_write(event)?;
        if reposted {
            state.rx.reposted(id)?;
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
        if state.status == Status::Failed {
            return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
        }
        let before = state.rx.credits();
        match state.rx.read_prefix(capacity, |offset, n| {
            self.grant.read_into(offset, destination(n))
        }) {
            Ok(n) => {
                if state.rx.credits() != before {
                    self.publish_head(&state.rx);
                    drop(state);
                    if self.head.is_none() {
                        self.progress.wake();
                    }
                }
                Poll::Ready(Ok(n))
            }
            Err(Error::WouldBlock) if state.status == Status::Eof => Poll::Ready(Ok(0)),
            Err(Error::WouldBlock) => Poll::Pending,
            Err(error) => {
                drop(state);
                self.finish(Status::Failed);
                Poll::Ready(Err(io::Error::other(error)))
            }
        }
    }

    pub fn poll_flush(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.writer.register(cx.waker());
        let state = self.state.lock().unwrap();
        if state.status == Status::Failed {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if state.writes.is_empty() {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }

    pub fn poll_close(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.poll_flush(cx))?;
        if !self.qp.is_closing() {
            self.qp.request_close();
        }
        match self.state.lock().unwrap().status {
            Status::Active => Poll::Pending,
            Status::Failed => Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
            Status::Eof => Poll::Ready(Ok(())),
        }
    }

    fn collect_writes(&self, cx: &mut Context<'_>) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        let before = state.writes.len();
        while let Some(ticket) = state.writes.front_mut() {
            let Poll::Ready((result, _)) = Pin::new(ticket).poll(cx) else {
                break;
            };
            result?;
            state.writes.pop_front();
        }
        if state.writes.len() != before {
            drop(state);
            self.writer.wake();
        }
        Ok(())
    }
}

pub(super) struct Notifications {
    receives: VecDeque<Receive>,
    repost: Option<(RecvEvent, RegisteredBuf)>,
    retirement: BoxFuture<'static, Result<()>>,
    retired: bool,
}

impl Notifications {
    pub fn new(qp: &QueuePair, receives: VecDeque<Receive>) -> Self {
        let observer = qp.clone();
        Self {
            receives,
            repost: None,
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

    pub fn start<T>(&mut self, shared: &Shared<T>, cx: &mut Context<'_>) -> Result<()> {
        shared.progress.register(cx.waker());
        if !self.retired
            && let Poll::Ready(result) = self.retirement.as_mut().poll(cx)
        {
            result?;
            self.retired = true;
        }
        shared.collect_writes(cx)
    }

    // Repost before applying any event. Process at most one RQ per turn.
    pub fn drain(
        &mut self,
        qp: &QueuePair,
        cx: &mut Context<'_>,
        mut apply: impl FnMut(RecvEvent, bool) -> Result<bool>,
    ) -> Result<()> {
        let budget = self.receives.len() + usize::from(self.repost.is_some());
        for _ in 0..budget {
            let (event, slot) = if let Some(pending) = self.repost.take() {
                pending
            } else {
                let ticket = self.receives.front_mut().unwrap();
                let Poll::Ready((result, slot)) = Pin::new(ticket).poll(cx) else {
                    return Ok(());
                };
                self.receives.pop_front();
                if flushed(&result) {
                    continue;
                }
                (result?, slot)
            };
            let reposted = if qp.is_closing() {
                false
            } else {
                match qp.try_submit(op::Recv::new(slot)) {
                    Ok(ticket) => {
                        self.receives.push_back(ticket);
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
                return Ok(());
            }
        }
        if !self.receives.is_empty() {
            cx.waker().wake_by_ref();
        }
        Ok(())
    }

    pub fn drained<T>(&self, shared: &Shared<T>) -> bool {
        if !self.retired || !self.receives.is_empty() || self.repost.is_some() {
            return false;
        }
        let mut state = shared.state.lock().unwrap();
        if state.tx.is_none() {
            state.waiting_for_tx = true;
            return false;
        }
        state.writes.is_empty()
    }
}
