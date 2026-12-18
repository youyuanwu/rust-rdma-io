//! Version-1 credit-ring byte stream. Hardware progress stays in the v3 driver.
#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::io::{self, IoSlice};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};

use futures::future::BoxFuture;
use futures::task::AtomicWaker;
use futures_io::{AsyncRead, AsyncWrite};

use super::ring::{CreditWindow, ReceiveRing, decode_credit_token, encode_credit_token};
use crate::v3::{
    CloseReason, DriverHandle, Listener, PoolConfig, PostError, PreparedQueuePair, QueuePair,
    RdmaBuf, RecvEvent, RegisteredBuf, RegisteredBufPool, RemoteRegion, SharedExport,
    SharedRegisteredMemory, Submitted, op,
};
use crate::{Error, Result};

#[cfg(all(test, feature = "tokio"))]
mod tests;

/// The two windows count records (including padding), not bytes. Each
/// send window must match the other endpoint's receive window out of band.
#[derive(Clone, Copy, Debug)]
pub struct CreditRingConfig {
    pub ring_capacity: usize,
    pub max_message_size: usize,
    pub send_window: usize,
    pub recv_window: usize,
}

impl Default for CreditRingConfig {
    fn default() -> Self {
        Self {
            ring_capacity: 65536,
            max_message_size: 1500,
            send_window: 4,
            recv_window: 4,
        }
    }
}

impl CreditRingConfig {
    fn validate(self) -> Result<ReceiveRing> {
        if !(1..=65535).contains(&self.max_message_size) || !(1..=65536).contains(&self.send_window)
        {
            return Err(Error::InvalidArg(
                "invalid credit-ring configuration".into(),
            ));
        }
        ReceiveRing::credit(self.ring_capacity, self.recv_window)
    }
}

type Receive = Submitted<op::Recv<RegisteredBuf>>;
type Write = Submitted<op::Write<RegisteredBuf>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Active,
    Eof,
    Failed,
}

struct State {
    // Taken by the sole writer during synchronous posting. Peer advances
    // wait for its return, including when only the padding was accepted.
    tx: Option<CreditWindow>,
    waiting_for_tx: bool,
    rx: ReceiveRing,
    writes: VecDeque<Write>,
    status: Status,
}

struct Shared {
    qp: QueuePair,
    grant: SharedExport,
    state: Mutex<State>,
    reader: AtomicWaker,
    writer: AtomicWaker,
    progress: AtomicWaker,
}

impl Shared {
    fn finish(&self, status: Status) {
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
}

/// A full-duplex WRITE_WITH_IMM stream with cumulative SEND_WITH_IMM credits.
/// Drive the returned [`CreditRingProgress`] independently of application I/O
/// and keep the core driver running. Close disconnects both directions.
/// Requires immediate data and the coherent Linux DMA assumptions of
/// [`SharedRegisteredMemory`]. A doorbell does not freeze the payload.
pub struct CreditRingStream {
    shared: Arc<Shared>,
    remote: RemoteRegion,
    pool: RegisteredBufPool,
    max_message_size: usize,
    closing: bool,
}

/// Caller-driven protocol work. Polling only the stream is insufficient.
/// Dropping this future before completion aborts the connection.
#[must_use = "drive credit-ring progress alongside application I/O"]
pub struct CreditRingProgress {
    shared: Arc<Shared>,
    receives: VecDeque<Receive>,
    repost: Option<(RecvEvent, RegisteredBuf)>,
    deferred: Option<RecvEvent>,
    credit: Option<Submitted<op::Send<()>>>,
    advertised: u32,
    retirement: BoxFuture<'static, Result<()>>,
    retired: bool,
    done: bool,
}

fn post_error<T>(error: PostError<T>) -> Error {
    match error {
        PostError::Rejected(error, _) | PostError::Fault(error) => error,
    }
}

impl CreditRingStream {
    /// Connect and exchange ring tokens. Apply the caller's runtime timeout
    /// to this future to bound setup, including a peer that withholds its token.
    pub async fn connect(
        driver: &DriverHandle,
        addr: SocketAddr,
        config: CreditRingConfig,
    ) -> Result<(Self, CreditRingProgress)> {
        let rx = config.validate()?;
        let prepared = driver.prepare_connect(addr).await?;
        Self::establish(prepared, config, rx).await
    }

    /// Accept and exchange ring tokens. A caller-supplied timeout around
    /// this future includes time spent waiting for an incoming connection.
    pub async fn accept(
        listener: &Listener,
        config: CreditRingConfig,
    ) -> Result<(Self, CreditRingProgress)> {
        let rx = config.validate()?;
        let prepared = listener.prepare_accept().await?;
        Self::establish(prepared, config, rx).await
    }

    async fn establish(
        prepared: PreparedQueuePair,
        config: CreditRingConfig,
        rx: ReceiveRing,
    ) -> Result<(Self, CreditRingProgress)> {
        let caps = prepared.capabilities()?;
        let depth = config.send_window + config.recv_window;
        if !caps.immediate_data
            || depth + 1 > caps.recv_capacity
            || config.send_window + 1 > caps.send_capacity
        {
            return Err(Error::InvalidArg(
                "insufficient credit-ring QP capabilities".into(),
            ));
        }
        let pd = prepared.pd();
        let memory = SharedRegisteredMemory::register(pd, config.ring_capacity)?;
        let pool = RegisteredBufPool::new(
            pd,
            PoolConfig {
                buffer_size: config.max_message_size,
                buffer_count: config.send_window,
            },
        )?;
        let slots = RegisteredBufPool::new(
            pd,
            PoolConfig {
                buffer_size: 1,
                buffer_count: depth,
            },
        )?;
        let token = RegisteredBuf::register(pd, vec![0; 20])?;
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
        let qp = prepared.connect().await?;
        let grant = qp.publish_shared(memory)?;
        let bytes = encode_credit_token(grant.descriptor())?;
        let send = RegisteredBuf::register(qp.pd(), bytes.to_vec())?;
        qp.send(send).await.0?;
        let (event, token) = token.await;
        if event? != (RecvEvent::Message { len: 20, imm: None }) {
            return Err(Error::ConnectionFault(
                "expected plain credit-ring token SEND",
            ));
        }
        let remote = decode_credit_token(token.as_slice())?;
        let tx = CreditWindow::new(remote.capacity(), config.send_window)?;
        let observer = qp.clone();
        let shared = Arc::new(Shared {
            qp,
            grant,
            state: Mutex::new(State {
                tx: Some(tx),
                waiting_for_tx: false,
                rx,
                writes: VecDeque::with_capacity(config.send_window),
                status: Status::Active,
            }),
            reader: AtomicWaker::new(),
            writer: AtomicWaker::new(),
            progress: AtomicWaker::new(),
        });
        let stream = Self {
            shared: shared.clone(),
            remote,
            pool,
            max_message_size: config.max_message_size,
            closing: false,
        };
        let progress = CreditRingProgress {
            shared,
            receives,
            repost: None,
            deferred: None,
            credit: None,
            advertised: 0,
            retirement: Box::pin(async move {
                match observer.closed().await {
                    CloseReason::PeerDisconnected | CloseReason::LocalClose => {
                        observer.retired().await
                    }
                    _ => Err(Error::ConnectionFault("credit-ring connection failed")),
                }
            }),
            retired: false,
            done: false,
        };
        Ok((stream, progress))
    }

    fn poll_send(&self, cx: &mut Context<'_>, bufs: &[IoSlice<'_>]) -> Poll<io::Result<usize>> {
        let requested = bufs
            .iter()
            .fold(0usize, |n, buf| n.saturating_add(buf.len()))
            .min(self.max_message_size);
        if requested == 0 {
            return Poll::Ready(Ok(0));
        }
        let shared = &self.shared;
        shared.writer.register(cx.waker());
        if self.closing || shared.qp.is_closing() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        self.post_prefix(cx, bufs, requested)
    }

    fn post_prefix(
        &self,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
        requested: usize,
    ) -> Poll<io::Result<usize>> {
        let shared = &self.shared;
        let mut tx = {
            let mut state = shared.state.lock().unwrap();
            if state.status != Status::Active {
                return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
            }
            state.tx.take().expect("single credit-ring writer")
        };
        let mut attempted = false;
        let mut posted = false;
        let result = tx.try_write(requested, |wr| {
            attempted = true;
            let mut slot = self.pool.try_acquire()?;
            super::gather(&mut slot, bufs, wr.payload_len())?;
            let op = op::Write::with_imm(slot, self.remote, wr.offset(), wr.immediate());
            let ticket = match shared.qp.try_submit(op) {
                Ok(ticket) => ticket,
                Err(PostError::Rejected(Error::ConnectionFault(_), _))
                    if shared.qp.is_closing() =>
                {
                    // Roll back only this unposted record. Earlier padding
                    // stays charged and the receive side still drains.
                    return Err(Error::WouldBlock);
                }
                Err(error) => return Err(post_error(error)),
            };
            shared.state.lock().unwrap().writes.push_back(ticket);
            posted = true;
            Ok(())
        });
        let mut state = shared.state.lock().unwrap();
        state.tx = Some(tx);
        let pending = !state.writes.is_empty();
        let resume = std::mem::take(&mut state.waiting_for_tx);
        drop(state);
        if posted || resume {
            shared.progress.wake();
        }
        match result {
            Ok(n) => Poll::Ready(Ok(n)),
            Err(Error::WouldBlock) if shared.qp.is_closing() => {
                Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()))
            }
            Err(Error::WouldBlock) => {
                if attempted && !pending {
                    cx.waker().wake_by_ref();
                }
                Poll::Pending
            }
            Err(error) => {
                shared.finish(Status::Failed);
                Poll::Ready(Err(io::Error::other(error)))
            }
        }
    }

    fn poll_bytes<'a>(
        &self,
        cx: &mut Context<'_>,
        capacity: usize,
        destination: impl FnOnce(usize) -> &'a mut [u8],
    ) -> Poll<io::Result<usize>> {
        if capacity == 0 {
            return Poll::Ready(Ok(0));
        }
        let shared = &self.shared;
        shared.reader.register(cx.waker());
        let mut state = shared.state.lock().unwrap();
        if state.status == Status::Failed {
            return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
        }
        let credits = state.rx.credits();
        match state.rx.read_prefix(capacity, |offset, n| {
            shared.grant.read_into(offset, destination(n))
        }) {
            Ok(n) => {
                let released = state.rx.credits() != credits;
                drop(state);
                if released {
                    shared.progress.wake();
                }
                Poll::Ready(Ok(n))
            }
            Err(Error::WouldBlock) if state.status == Status::Eof => Poll::Ready(Ok(0)),
            Err(Error::WouldBlock) => Poll::Pending,
            Err(error) => {
                drop(state);
                shared.finish(Status::Failed);
                Poll::Ready(Err(io::Error::other(error)))
            }
        }
    }
}

impl AsyncRead for CreditRingStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        self.poll_bytes(cx, buf.len(), |n| &mut buf[..n])
    }
}

impl AsyncWrite for CreditRingStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.poll_send(cx, &[IoSlice::new(buf)])
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.poll_send(cx, bufs)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.shared.writer.register(cx.waker());
        let state = self.shared.state.lock().unwrap();
        if state.status == Status::Failed {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if state.writes.is_empty() {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.closing = true;
        ready!(self.as_mut().poll_flush(cx))?;
        let shared = &self.shared;
        if !shared.qp.is_closing() {
            shared.qp.request_close();
        }
        match shared.state.lock().unwrap().status {
            Status::Active => Poll::Pending,
            Status::Failed => Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
            Status::Eof => Poll::Ready(Ok(())),
        }
    }
}

impl Drop for CreditRingStream {
    fn drop(&mut self) {
        if !self.shared.qp.is_closing() {
            self.shared.qp.abort();
        }
    }
}

impl CreditRingProgress {
    fn collect_writes(&self, cx: &mut Context<'_>) -> Result<()> {
        let mut state = self.shared.state.lock().unwrap();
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
            self.shared.writer.wake();
        }
        Ok(())
    }

    fn apply_credit(&mut self, event: RecvEvent) -> Result<bool> {
        let mut state = self.shared.state.lock().unwrap();
        let Some(tx) = &mut state.tx else {
            state.waiting_for_tx = true;
            self.deferred = Some(event);
            return Ok(false);
        };
        tx.on_credit(event)?;
        drop(state);
        self.shared.writer.wake();
        Ok(true)
    }

    fn notifications(&mut self, cx: &mut Context<'_>) -> Result<()> {
        if let Some(event) = self.deferred.take()
            && !self.apply_credit(event)?
        {
            return Ok(());
        }
        // At most one RQ's worth of completions per turn. Repost before
        // spending a peer credit or publishing a released payload range.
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
                if matches!(
                    result,
                    Err(Error::WorkCompletion {
                        status: rdma_io_sys::IBV_WC_WR_FLUSH_ERR,
                        ..
                    })
                ) {
                    continue;
                }
                (result?, slot)
            };
            let qp = &self.shared.qp;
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
            match event {
                RecvEvent::RemoteWrite { .. } => {
                    let mut state = self.shared.state.lock().unwrap();
                    let id = state.rx.on_write(event)?;
                    if reposted {
                        state.rx.reposted(id)?;
                    }
                    drop(state);
                    self.shared.reader.wake();
                }
                RecvEvent::Message { .. } => {
                    if !self.apply_credit(event)? {
                        return Ok(());
                    }
                }
            }
        }
        if !self.receives.is_empty() {
            cx.waker().wake_by_ref();
        }
        Ok(())
    }

    fn return_credits(&mut self, cx: &mut Context<'_>) -> Result<()> {
        let qp = &self.shared.qp;
        if let Some(ticket) = &mut self.credit {
            let Poll::Ready((result, ())) = Pin::new(ticket).poll(cx) else {
                return Ok(());
            };
            self.credit = None;
            match result {
                Err(Error::WorkCompletion {
                    status: rdma_io_sys::IBV_WC_WR_FLUSH_ERR,
                    ..
                }) if qp.is_closing() => return Ok(()),
                result => result?,
            }
        }
        let count = self.shared.state.lock().unwrap().rx.credits();
        if count != self.advertised && !qp.is_closing() {
            match qp.try_submit(op::Send::with_imm((), count)) {
                Ok(ticket) => {
                    self.credit = Some(ticket);
                    self.advertised = count;
                }
                Err(PostError::Rejected(Error::WouldBlock, _)) => {}
                Err(PostError::Rejected(Error::ConnectionFault(_), _)) if qp.is_closing() => {
                    return Ok(());
                }
                Err(error) => return Err(post_error(error)),
            }
            // Arm the new ticket or retry transient registry contention.
            cx.waker().wake_by_ref();
        }
        Ok(())
    }

    fn turn(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        self.shared.progress.register(cx.waker());
        if !self.retired
            && let Poll::Ready(result) = self.retirement.as_mut().poll(cx)
        {
            result?;
            self.retired = true;
        }
        self.collect_writes(cx)?;
        self.notifications(cx)?;
        self.return_credits(cx)?;
        if self.retired
            && self.receives.is_empty()
            && self.repost.is_none()
            && self.deferred.is_none()
            && self.credit.is_none()
        {
            let mut state = self.shared.state.lock().unwrap();
            if state.tx.is_none() {
                state.waiting_for_tx = true;
            } else if state.writes.is_empty() {
                return Poll::Ready(Ok(()));
            }
        }
        Poll::Pending
    }
}

impl Future for CreditRingProgress {
    type Output = Result<()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let result = ready!(self.turn(cx));
        self.done = true;
        self.shared.finish(if result.is_ok() {
            Status::Eof
        } else {
            Status::Failed
        });
        Poll::Ready(result)
    }
}

impl Drop for CreditRingProgress {
    fn drop(&mut self) {
        if !self.done {
            self.shared.finish(Status::Failed);
        }
    }
}

#[cfg(feature = "tokio")]
impl tokio::io::AsyncRead for CreditRingStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let n = ready!(self.poll_bytes(cx, buf.remaining(), |n| buf.initialize_unfilled_to(n)))?;
        buf.advance(n);
        Poll::Ready(Ok(()))
    }
}

#[cfg(feature = "tokio")]
impl tokio::io::AsyncWrite for CreditRingStream {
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
