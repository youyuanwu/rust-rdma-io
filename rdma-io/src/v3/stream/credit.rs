//! Credit-ring byte stream. Hardware progress stays in the v3 driver.
#![forbid(unsafe_code)]

use std::io::{self, IoSlice};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};

use futures_io::{AsyncRead, AsyncWrite};

use super::ring::{
    CreditWindow, ReceiveRing, RingProtocol, decode_credit_token, encode_credit_token,
};
use super::ring_io::{Notifications, Shared, exchange, prepost};
use super::{StreamAbort, StreamRole, post_error};
use crate::v3::{
    DriverHandle, Listener, PoolConfig, PostError, PreparedQueuePair, QueueDepths, RdmaBuf,
    RecvEvent, RegisteredBufPool, RegisteredWords, RemoteRegion, SharedRegisteredMemory, Submitted,
    op,
};
use crate::{Error, Result};

#[cfg(all(test, feature = "tokio"))]
mod tests;

/// The two windows count records (including padding), not bytes. Each
/// send window must match the other endpoint's receive window out of band.
#[derive(Clone, Copy, Debug)]
pub struct CreditRingConfig {
    pub ring_capacity: usize,
    /// Maximum payload per WRITE and size of each registered send slot (default 4 KiB).
    pub max_message_size: usize,
    pub send_window: usize,
    pub recv_window: usize,
}

impl Default for CreditRingConfig {
    fn default() -> Self {
        let window = super::DEFAULT_RING_CAPACITY / super::DEFAULT_RING_MAX_MESSAGE_SIZE;
        Self {
            ring_capacity: super::DEFAULT_RING_CAPACITY,
            max_message_size: super::DEFAULT_RING_MAX_MESSAGE_SIZE,
            send_window: window,
            recv_window: window,
        }
    }
}

impl CreditRingConfig {
    /// Per-QP reservation for both windows, the token, FIN and DRAINED.
    pub fn queue_depths(self) -> Result<QueueDepths> {
        let recv = self
            .send_window
            .checked_add(self.recv_window)
            .and_then(|n| n.checked_add(3))
            .filter(|&n| n <= i32::MAX as usize)
            .ok_or_else(|| Error::InvalidArg("credit-ring receive depth overflow".into()))?;
        let depths = QueueDepths::default();
        // Reserve one additional send for returning credits to the peer.
        Ok(QueueDepths {
            send: depths.send.max(self.send_window as u32 + 1),
            recv: recv as u32,
        })
    }

    fn validate(self) -> Result<ReceiveRing> {
        if !(1..=65535).contains(&self.max_message_size)
            || !(1..=super::ring::MAX_RING_CAPACITY).contains(&self.send_window)
        {
            return Err(Error::InvalidArg(
                "invalid credit-ring configuration".into(),
            ));
        }
        ReceiveRing::credit(self.ring_capacity, self.recv_window)
    }
}

/// A full-duplex WRITE_WITH_IMM stream with cumulative SEND_WITH_IMM credits.
/// Drive [`CreditRingDriver`] alongside application I/O and the core driver.
/// Close ends writes only. Normal drop abandons unread bytes and requests
/// graceful shutdown. Check the connection driver's result under a
/// caller-supplied deadline.
/// Requires immediate data and the coherent Linux DMA assumptions of
/// [`SharedRegisteredMemory`]. A doorbell does not freeze the payload.
/// The connector also requires negotiated outbound RDMA READ capacity.
pub struct CreditRingStream {
    shared: Arc<Shared<CreditWindow>>,
    remote: RemoteRegion,
    pool: RegisteredBufPool,
    max_message_size: usize,
}

/// Drives credit-ring I/O and shutdown through local retirement. Poll from
/// establishment, even while the application is idle. Dropping this future
/// before completion aborts the connection.
#[must_use = "drive the credit-ring connection alongside application I/O"]
pub struct CreditRingDriver {
    shared: Arc<Shared<CreditWindow>>,
    notifications: Notifications,
    credit: Option<Submitted<op::Send<()>>>,
    advertised: u32,
    done: bool,
}

impl CreditRingStream {
    /// Request forced teardown without waiting for DMA retirement.
    pub fn abort(&self) {
        self.shared.abort();
    }

    /// Allow a supervisor to abort even while another task owns the stream.
    pub fn abort_handle(&self) -> StreamAbort {
        StreamAbort::new(&self.shared)
    }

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
    ) -> Result<(Self, CreditRingDriver)> {
        let rx = config.validate()?;
        let prepared = driver.prepare_connect(addr, config.queue_depths()?).await?;
        Self::establish(prepared, config, rx, StreamRole::Connector).await
    }

    /// Accept and exchange ring tokens. A caller-supplied timeout around
    /// this future includes time spent waiting for an incoming connection.
    pub async fn accept(
        listener: &Listener,
        config: CreditRingConfig,
    ) -> Result<(Self, CreditRingDriver)> {
        let rx = config.validate()?;
        let prepared = listener.prepare_accept(config.queue_depths()?).await?;
        Self::establish(prepared, config, rx, StreamRole::Acceptor).await
    }

    async fn establish(
        prepared: PreparedQueuePair,
        config: CreditRingConfig,
        rx: ReceiveRing,
        role: StreamRole,
    ) -> Result<(Self, CreditRingDriver)> {
        let caps = prepared.capabilities()?;
        let depth = config.queue_depths()?.recv as usize - 1;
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
        let control = RegisteredWords::register(pd, &[0; RingProtocol::Credit.control_words()])?;
        let pool = RegisteredBufPool::new(
            pd,
            PoolConfig {
                buffer_size: config.max_message_size,
                buffer_count: config.send_window,
            },
        )?;
        let (token, receives) = prepost(&prepared, depth)?;
        let qp = prepared.establish().await?;
        if role == StreamRole::Connector && qp.capabilities()?.read_capacity == 0 {
            return Err(Error::InvalidArg(
                "credit-ring connector requires outbound READ capacity".into(),
            ));
        }
        let grant = qp.publish_shared(memory)?;
        let control = qp.publish_words(control)?;
        let bytes = encode_credit_token(grant.descriptor(), control.descriptor())?;
        let token = exchange(&qp, token, bytes).await?;
        let (remote, remote_control) = decode_credit_token(token.as_slice())?;
        let tx = CreditWindow::new(remote.capacity(), config.send_window)?;
        let notifications = Notifications::new(&qp, receives, role, remote_control, token);
        let shared = Shared::new(
            qp,
            grant,
            control,
            RingProtocol::Credit,
            tx,
            rx,
            config.send_window,
        )?;
        let stream = Self {
            shared: shared.clone(),
            remote,
            pool,
            max_message_size: config.max_message_size,
        };
        let driver = CreditRingDriver {
            shared,
            notifications,
            credit: None,
            advertised: 0,
            done: false,
        };
        Ok((stream, driver))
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
        if shared.qp.is_closing() {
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

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.shared.poll_close(cx)
    }
}

impl Drop for CreditRingStream {
    fn drop(&mut self) {
        self.shared.life.release();
    }
}

impl CreditRingDriver {
    /// Observe when the application drops the stream, not when it closes
    /// writes. The detached wait retains neither the driver nor the QP.
    pub fn released(&self) -> impl Future<Output = std::time::Instant> + Send + 'static + use<> {
        self.shared.life.released()
    }

    fn turn(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let shared = &self.shared;
        ready!(
            self.notifications
                .poll_receives(shared, cx, |event, reposted| {
                    match event {
                        RecvEvent::RemoteWrite { .. } => shared.on_write(event, reposted)?,
                        RecvEvent::Message { .. } => {
                            let mut state = shared.state.lock().unwrap();
                            let Some(tx) = &mut state.tx else {
                                state.waiting_for_tx = true;
                                return Ok(false);
                            };
                            tx.on_credit(event)?;
                            drop(state);
                            shared.writer.wake();
                        }
                    }
                    Ok(true)
                })
        )?;
        match self.poll_sends(cx) {
            Poll::Ready(Err(error)) => self.notifications.fail_send(&self.shared, cx, error),
            result => result,
        }
    }

    fn return_credits(&mut self, cx: &mut Context<'_>) -> Result<()> {
        let qp = &self.shared.qp;
        if let Some(ticket) = &mut self.credit {
            let Poll::Ready((result, ())) = Pin::new(ticket).poll(cx) else {
                return Ok(());
            };
            self.credit = None;
            result?;
        }
        if self.notifications.peer_fin {
            return Ok(());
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

    fn poll_sends(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let writes_drained = self.shared.collect_writes(cx)?;
        self.return_credits(cx)?;
        self.notifications
            .poll_shutdown(&self.shared, cx, writes_drained, self.credit.is_none())
    }
}

impl Future for CreditRingDriver {
    type Output = Result<()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let result = ready!(self.turn(cx));
        self.done = true;
        Poll::Ready(self.shared.complete(result))
    }
}

impl Drop for CreditRingDriver {
    fn drop(&mut self) {
        if !self.done {
            self.shared.abort();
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
