//! Read ring. One RDMA READ samples the consumed head and notification reposts.
#![forbid(unsafe_code)]

use std::io::{self, IoSlice};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};

use futures_io::{AsyncRead, AsyncWrite};

use super::ring::{
    ReadFeedback, ReadWindow, ReceiveRing, RingProtocol, decode_read_token, encode_read_token,
};
use super::ring_io::{Notifications, Shared, exchange, prepost};
use super::{StreamAbort, StreamRole, post_error};
use crate::v3::{
    DriverHandle, Listener, PostError, PreparedQueuePair, QueueDepths, QueuePair, RdmaBuf,
    RegisteredBuf, RegisteredBufRanges, RegisteredWords, RemoteRegion, SharedRegisteredMemory,
    Submitted, op,
};
use crate::{Error, Result};

#[cfg(all(test, feature = "tokio"))]
mod tests;

/// The local send pipeline (43) and advertised receive window (128) are
/// independent. Feedback starts at one quarter of the peer's window remaining.
/// The byte threshold reserves space in addition to the one-byte gap.
/// Setup requests one extra send slot for feedback and two extra receives
/// for the token and FIN. Tag 8 requires upgraded peers on both ends.
#[derive(Clone, Copy, Debug)]
pub struct ReadRingConfig {
    pub ring_capacity: usize,
    /// Maximum payload per outbound WRITE (default 4 KiB). Larger writes
    /// are split across multiple stream operations.
    pub max_message_size: usize,
    pub min_free_threshold: usize,
    pub send_pipeline: usize,
    /// Notification slots advertised to the peer (3 to 65535).
    pub recv_pipeline: usize,
}

impl Default for ReadRingConfig {
    fn default() -> Self {
        Self {
            ring_capacity: super::DEFAULT_RING_CAPACITY,
            max_message_size: super::DEFAULT_RING_MAX_MESSAGE_SIZE,
            min_free_threshold: 128,
            send_pipeline: 43,
            recv_pipeline: 128,
        }
    }
}

impl ReadRingConfig {
    fn validate(self) -> Result<ReceiveRing> {
        if !(1..=65535).contains(&self.max_message_size)
            || self.min_free_threshold >= super::ring::MAX_RING_CAPACITY - 1
            || !(3..i32::MAX as usize).contains(&self.send_pipeline)
            || !(3..=u16::MAX as usize).contains(&self.recv_pipeline)
        {
            return Err(Error::InvalidArg("invalid read-ring configuration".into()));
        }
        ReceiveRing::read(self.ring_capacity)
    }

    fn depths(self) -> QueueDepths {
        QueueDepths {
            send: self.send_pipeline as u32 + 1,
            recv: self.recv_pipeline as u32 + 2,
        }
    }
}

struct Sender {
    window: ReadWindow,
    remote_control: RemoteRegion,
    sample: Option<RegisteredBuf>,
    read: Option<Submitted<op::Read<RegisteredBuf>>>,
}

impl Sender {
    // Post immediately on pressure or low water. Progress retries transient
    // admission contention even if the application cancels the blocked write.
    fn refresh(&mut self, qp: &QueuePair) -> Result<()> {
        if !self.window.needs_head_read() || qp.is_closing() {
            return Ok(());
        }
        let sample = self
            .sample
            .take()
            .ok_or(Error::ConnectionFault("missing head READ buffer"))?;
        match qp.try_submit(op::Read::new(sample, self.remote_control, 0)) {
            Ok(ticket) => {
                self.read = Some(ticket);
                self.window.head_read_posted()
            }
            Err(PostError::Rejected(Error::WouldBlock, op)) => {
                self.sample = Some(op.into_inner());
                Ok(())
            }
            Err(PostError::Rejected(Error::ConnectionFault(_), op)) if qp.is_closing() => {
                self.sample = Some(op.into_inner());
                Ok(())
            }
            Err(error) => Err(post_error(error)),
        }
    }
}

/// Full-duplex pipelined WRITE_WITH_IMM stream. Drive [`ReadRingDriver`]
/// alongside application I/O and the core driver. Close ends writes only.
/// Normal drop abandons unread bytes and requests graceful shutdown.
/// Check the connection driver's result under a caller-supplied deadline.
///
/// Requires the Linux DMA assumptions of [`SharedRegisteredMemory`], matching
/// native byte order and coherent, untorn aligned words within an eight-byte
/// remote READ during CPU updates. Verbs does not advertise this. As in
/// the original protocol, a torn but plausible sample can corrupt the stream.
pub struct ReadRingStream {
    shared: Arc<Shared<Sender>>,
    remote: RemoteRegion,
    send_ring: RegisteredBufRanges,
    max_message_size: usize,
}

/// Drives read-ring I/O and shutdown through local retirement. Poll from
/// establishment, even while the application is idle. Dropping this future
/// before completion aborts the connection.
#[must_use = "drive the read-ring connection alongside application I/O"]
pub struct ReadRingDriver {
    shared: Arc<Shared<Sender>>,
    notifications: Notifications,
    done: bool,
}

impl ReadRingStream {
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

    /// Connect and exchange tokens. Apply the caller's timeout to this future.
    pub async fn connect(
        driver: &DriverHandle,
        addr: SocketAddr,
        config: ReadRingConfig,
    ) -> Result<(Self, ReadRingDriver)> {
        let rx = config.validate()?;
        let prepared = driver.prepare_connect(addr, config.depths()).await?;
        Self::establish(prepared, config, rx, StreamRole::Connector).await
    }

    /// Accept and exchange tokens. A caller deadline includes the listener wait.
    pub async fn accept(
        listener: &Listener,
        config: ReadRingConfig,
    ) -> Result<(Self, ReadRingDriver)> {
        let rx = config.validate()?;
        let prepared = listener.prepare_accept(config.depths()).await?;
        Self::establish(prepared, config, rx, StreamRole::Acceptor).await
    }

    async fn establish(
        prepared: PreparedQueuePair,
        config: ReadRingConfig,
        rx: ReceiveRing,
        role: StreamRole,
    ) -> Result<(Self, ReadRingDriver)> {
        let caps = prepared.capabilities()?;
        if !caps.immediate_data
            || config.recv_pipeline + 2 > caps.recv_capacity
            || config.send_pipeline >= caps.send_capacity
        {
            return Err(Error::InvalidArg(
                "insufficient read-ring QP capabilities".into(),
            ));
        }
        let memory = SharedRegisteredMemory::register(prepared.pd(), config.ring_capacity)?;
        let control =
            RegisteredWords::register(prepared.pd(), &[0; RingProtocol::Read.control_words()])?;
        let sample = RegisteredBuf::register(prepared.pd(), vec![0; ReadFeedback::SIZE])?;
        let (token, receives) = prepost(&prepared, config.recv_pipeline + 1)?;
        let qp = prepared.establish().await?;
        if qp.capabilities()?.read_capacity == 0 {
            return Err(Error::InvalidArg(
                "read ring requires outbound READ capacity".into(),
            ));
        }
        let grant = qp.publish_shared(memory)?;
        let control = qp.publish_words(control)?;
        let bytes = encode_read_token(
            grant.descriptor(),
            control.descriptor(),
            config.recv_pipeline as u16,
        )?;
        let token = exchange(&qp, token, bytes).await?;
        let (remote, remote_control, peer_window) = decode_read_token(token.as_slice())?;
        let tx = Sender {
            window: ReadWindow::new(
                remote.capacity(),
                config.send_pipeline,
                config.min_free_threshold,
                peer_window,
            )?,
            remote_control,
            sample: Some(sample),
            read: None,
        };
        let send_ring = RegisteredBufRanges::new(qp.pd(), remote.capacity())?;
        let notifications = Notifications::new(&qp, receives, role, remote_control, token);
        let shared = Shared::new(
            qp,
            grant,
            control,
            RingProtocol::Read,
            tx,
            rx,
            config.send_pipeline,
        )?;
        let stream = Self {
            shared: shared.clone(),
            remote,
            send_ring,
            max_message_size: config.max_message_size,
        };
        Ok((
            stream,
            ReadRingDriver {
                shared,
                notifications,
                done: false,
            },
        ))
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
        let (mut tx, writes) = ready!(shared.begin_post(cx))?;
        let mut attempted = false;
        let mut posted = false;
        let mut result = tx.window.try_write(requested, writes, |wr| {
            attempted = true;
            let start = wr.offset();
            let slot = self
                .send_ring
                .try_acquire(start..start + wr.payload_len())?;
            shared.post_write(slot, bufs, self.remote, wr)?;
            posted = true;
            Ok(())
        });
        let refresh = tx.window.needs_head_read();
        if refresh
            && matches!(result, Ok(_) | Err(Error::WouldBlock))
            && let Err(error) = tx.refresh(&shared.qp)
        {
            if let Ok(accepted) = result {
                // The data WR already owns this prefix. Reporting a failed
                // write could cause the caller to send the same bytes twice.
                tracing::error!(%error, accepted, "head READ failed after accepted WRITE");
                shared.abort();
            } else {
                result = Err(error);
            }
        }
        shared.end_post(cx, tx, attempted, posted || refresh, result)
    }
}

impl ReadRingDriver {
    /// Observe when the application drops the stream, not when it closes
    /// writes. The detached wait retains neither the driver nor the QP.
    pub fn released(&self) -> impl Future<Output = std::time::Instant> + Send + 'static + use<> {
        self.shared.life.released()
    }

    fn poll_head(&self, cx: &mut Context<'_>) -> Result<bool> {
        let shared = &self.shared;
        let mut state = shared.state.lock().unwrap();
        let sealed = state.sealed;
        let Some(tx) = &mut state.tx else {
            state.waiting_for_tx = true;
            return Ok(false);
        };
        if let Some(ticket) = &mut tx.read {
            let Poll::Ready((result, sample)) = Pin::new(ticket).poll(cx) else {
                return Ok(false);
            };
            tx.read = None;
            result?;
            let feedback = ReadFeedback::decode(sample.as_slice())?;
            tx.window.on_feedback(feedback.head, feedback.reposted)?;
            tx.sample = Some(sample);
            drop(state);
            // Unchanged samples also drive heartbeat retries.
            shared.writer.wake();
        } else if !sealed && tx.window.needs_head_read() && !shared.qp.is_closing() {
            let mut tx = state.tx.take().unwrap();
            drop(state);
            let result = tx.refresh(&shared.qp);
            shared.state.lock().unwrap().tx = Some(tx);
            result?;
            cx.waker().wake_by_ref();
            return Ok(false);
        }
        Ok(true)
    }

    fn turn(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let shared = &self.shared;
        ready!(
            self.notifications
                .poll_receives(shared, cx, |event, reposted| {
                    shared.on_write(event, reposted)?;
                    Ok(true)
                })
        )?;
        match self.poll_sends(cx) {
            Poll::Ready(Err(error)) => self.notifications.fail_send(&self.shared, cx, error),
            result => result,
        }
    }

    fn poll_sends(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let shared = &self.shared;
        let writes_drained = shared.collect_writes(cx)?;
        let head_drained = self.poll_head(cx)?;
        self.notifications
            .poll_shutdown(shared, cx, writes_drained && head_drained, true)
    }
}

impl Future for ReadRingDriver {
    type Output = Result<()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let result = ready!(self.turn(cx));
        self.done = true;
        Poll::Ready(self.shared.complete(result))
    }
}

impl Drop for ReadRingDriver {
    fn drop(&mut self) {
        if !self.done {
            self.shared.abort();
        }
    }
}

impl Drop for ReadRingStream {
    fn drop(&mut self) {
        self.shared.life.release();
    }
}

impl AsyncRead for ReadRingStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        self.shared.poll_bytes(cx, buf.len(), |n| &mut buf[..n])
    }
}

impl AsyncWrite for ReadRingStream {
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

#[cfg(feature = "tokio")]
impl tokio::io::AsyncRead for ReadRingStream {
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
impl tokio::io::AsyncWrite for ReadRingStream {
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
