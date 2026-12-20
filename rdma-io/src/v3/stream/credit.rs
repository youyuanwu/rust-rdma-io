//! Credit-ring byte stream. Hardware progress stays in the v3 driver.
#![forbid(unsafe_code)]

use std::io::{self, IoSlice};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};

use futures_io::{AsyncRead, AsyncWrite};

use super::ring::{CreditWindow, ReceiveRing, decode_credit_token, encode_credit_token};
use super::ring_io::{Notifications, Shared, Status, exchange, flushed, post_error, prepost};
use crate::v3::{
    DriverHandle, Listener, PoolConfig, PostError, PreparedQueuePair, QueueDepths, RdmaBuf,
    RecvEvent, RegisteredBufPool, RegisteredWords, RemoteRegion, SharedRegisteredMemory, Submitted,
    op,
};
use crate::{Error, Result};

#[cfg(all(test, feature = "tokio"))]
mod tests;

enum Role {
    Connector,
    Acceptor,
}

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

/// A full-duplex WRITE_WITH_IMM stream with cumulative SEND_WITH_IMM credits.
/// Drive the returned [`CreditRingProgress`] independently of application I/O
/// and keep the core driver running. Close disconnects both directions.
/// Requires immediate data and the coherent Linux DMA assumptions of
/// [`SharedRegisteredMemory`]. A doorbell does not freeze the payload.
/// The connector also requires negotiated outbound RDMA READ capacity.
pub struct CreditRingStream {
    shared: Arc<Shared<CreditWindow>>,
    remote: RemoteRegion,
    pool: RegisteredBufPool,
    max_message_size: usize,
    closing: bool,
}

/// Caller-driven protocol work. Polling only the stream is insufficient.
/// Dropping this future before completion aborts the connection.
#[must_use = "drive credit-ring progress alongside application I/O"]
pub struct CreditRingProgress {
    shared: Arc<Shared<CreditWindow>>,
    notifications: Notifications,
    deferred: Option<RecvEvent>,
    credit: Option<Submitted<op::Send<()>>>,
    advertised: u32,
    done: bool,
}

impl CreditRingStream {
    /// Remote address supplied by RDMA CM.
    pub fn peer_addr(&self) -> Option<SocketAddr> {
        self.shared.qp.peer_addr()
    }

    /// Connect and exchange ring tokens. Apply the caller's runtime timeout
    /// to this future to bound setup, including a peer that withholds its token.
    pub async fn connect(
        driver: &DriverHandle,
        addr: SocketAddr,
        config: CreditRingConfig,
    ) -> Result<(Self, CreditRingProgress)> {
        let rx = config.validate()?;
        let prepared = driver.prepare_connect(addr, QueueDepths::default()).await?;
        Self::establish(prepared, config, rx, Role::Connector).await
    }

    /// Accept and exchange ring tokens. A caller-supplied timeout around
    /// this future includes time spent waiting for an incoming connection.
    pub async fn accept(
        listener: &Listener,
        config: CreditRingConfig,
    ) -> Result<(Self, CreditRingProgress)> {
        let rx = config.validate()?;
        let prepared = listener.prepare_accept(QueueDepths::default()).await?;
        Self::establish(prepared, config, rx, Role::Acceptor).await
    }

    async fn establish(
        prepared: PreparedQueuePair,
        config: CreditRingConfig,
        rx: ReceiveRing,
        role: Role,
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
        let control = RegisteredWords::register(pd, &[0, 0])?;
        let pool = RegisteredBufPool::new(
            pd,
            PoolConfig {
                buffer_size: config.max_message_size,
                buffer_count: config.send_window,
            },
        )?;
        let (token, receives) = prepost(&prepared, depth)?;
        let qp = prepared.establish().await?;
        if matches!(role, Role::Connector) && qp.capabilities()?.read_capacity == 0 {
            return Err(Error::InvalidArg(
                "credit-ring connector requires outbound READ capacity".into(),
            ));
        }
        let grant = qp.publish_shared(memory)?;
        let control = qp.publish_words(control)?;
        let bytes = encode_credit_token(grant.descriptor(), control.descriptor())?;
        let token = exchange(&qp, token, bytes).await?;
        // Credit traffic uses neither word. The QP retains the grant through retirement.
        let (remote, _) = decode_credit_token(token.as_slice())?;
        let tx = CreditWindow::new(remote.capacity(), config.send_window)?;
        let notifications = Notifications::new(&qp, receives);
        let shared = Shared::new(qp, grant, None, tx, rx, config.send_window);
        let stream = Self {
            shared: shared.clone(),
            remote,
            pool,
            max_message_size: config.max_message_size,
            closing: false,
        };
        let progress = CreditRingProgress {
            shared,
            notifications,
            deferred: None,
            credit: None,
            advertised: 0,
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
        let (mut tx, _) = ready!(shared.begin_post(cx))?;
        let mut attempted = false;
        let mut posted = false;
        let result = tx.try_write(requested, |wr| {
            attempted = true;
            shared.post_write(self.pool.try_acquire()?, bufs, self.remote, wr)?;
            posted = true;
            Ok(())
        });
        shared.end_post(cx, tx, attempted, posted, result)
    }
}

impl AsyncRead for CreditRingStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        self.shared.poll_bytes(cx, buf.len(), |n| &mut buf[..n])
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
        self.shared.poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.closing = true;
        self.shared.poll_close(cx)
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
    fn notifications(&mut self, cx: &mut Context<'_>) -> Result<()> {
        let shared = &self.shared;
        let deferred = self.deferred.take();
        let mut apply = |event, reposted| {
            match event {
                RecvEvent::RemoteWrite { .. } => shared.on_write(event, reposted)?,
                RecvEvent::Message { .. } => {
                    let mut state = shared.state.lock().unwrap();
                    let Some(tx) = &mut state.tx else {
                        state.waiting_for_tx = true;
                        self.deferred = Some(event);
                        return Ok(false);
                    };
                    tx.on_credit(event)?;
                    drop(state);
                    shared.writer.wake();
                }
            }
            Ok(true)
        };
        if let Some(event) = deferred
            && !apply(event, false)?
        {
            return Ok(());
        }
        self.notifications.drain(&shared.qp, cx, apply)
    }

    fn return_credits(&mut self, cx: &mut Context<'_>) -> Result<()> {
        let qp = &self.shared.qp;
        if let Some(ticket) = &mut self.credit {
            let Poll::Ready((result, ())) = Pin::new(ticket).poll(cx) else {
                return Ok(());
            };
            self.credit = None;
            if flushed(&result) && qp.is_closing() {
                return Ok(());
            }
            result?;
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
        self.notifications.start(&self.shared, cx)?;
        self.notifications(cx)?;
        self.return_credits(cx)?;
        if self.deferred.is_none()
            && self.credit.is_none()
            && self.notifications.drained(&self.shared)
        {
            return Poll::Ready(Ok(()));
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
        let n = ready!(
            self.shared
                .poll_bytes(cx, buf.remaining(), |n| buf.initialize_unfilled_to(n))
        )?;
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
