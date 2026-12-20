#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::future::poll_fn;
use std::io::{self, IoSlice};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll, ready};

use futures::future::BoxFuture;
use futures::task::AtomicWaker;
use futures_io::{AsyncRead, AsyncWrite};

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
    pub send: PoolConfig,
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

enum Phase {
    Open,
    Sealed,
    FinPosted(SendTicket),
    FinSent,
    DrainedPosted(SendTicket),
    Closing,
    Finished,
}

enum Outcome {
    Aborted,
    Finished,
}

struct Control {
    qp: QueuePair,
    outcome: OnceLock<Outcome>,
    abort_waiter: AtomicWaker,
}

impl AbortTarget for Control {
    fn abort(&self) {
        if self.outcome.set(Outcome::Aborted).is_ok() {
            self.abort_waiter.wake();
            self.qp.abort();
        }
    }
}

/// An ordered byte stream over plain RC SEND/RECV, with no wire framing.
///
/// Keep the caller's v3 driver running. Writes post one SEND and may accept
/// a prefix. Flush waits for local completions, not peer consumption. Close
/// seals writes and sends FIN; reads remain available. Both peers must read
/// through EOF and drive [`Self::finish`] under a caller-supplied deadline.
/// Dropping an unfinished stream aborts it. Keep reading while writing on
/// both peers: unread data eventually exhausts the bounded receive queues.
pub struct SendRecvStream {
    control: Arc<Control>,
    role: StreamRole,
    pool: RegisteredBufPool,
    sends: VecDeque<SendTicket>,
    receives: VecDeque<Submitted<op::Recv<RegisteredBuf>>>,
    partial: Option<(RegisteredBuf, usize)>,
    repost: Option<RegisteredBuf>,
    eof: bool,
    phase: Phase,
    closed: BoxFuture<'static, CloseReason>,
    retirement: Option<BoxFuture<'static, Result<()>>>,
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
    ) -> Result<Self> {
        let role = StreamRole::Connector;
        let depths = config.queue_depths(role)?;
        let prepared = driver.prepare_connect(addr, depths).await?;
        Self::establish(prepared, config, depths, role).await
    }

    /// Accept with stream-owned receives posted before the handshake.
    pub async fn accept(listener: &Listener, config: SendRecvConfig) -> Result<Self> {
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
    ) -> Result<Self> {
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
        let retirement = async move {
            match receiver.closed().await {
                CloseReason::LocalClose | CloseReason::PeerDisconnected => receiver.retired().await,
                _ => Err(Error::ConnectionFault("SEND/RECV connection failed")),
            }
        };
        Ok(Self {
            control: Arc::new(Control {
                qp,
                outcome: OnceLock::new(),
                abort_waiter: AtomicWaker::new(),
            }),
            role,
            pool,
            sends: VecDeque::new(),
            receives,
            partial: None,
            repost: None,
            eof: false,
            phase: Phase::Open,
            closed: Box::pin(async move { sender.closed().await }),
            retirement: Some(Box::pin(retirement)),
        })
    }

    /// Request forced teardown. This does not establish DMA retirement.
    pub fn abort(&self) {
        self.control.abort();
    }

    /// Allow a supervisor to abort even while another task owns the stream.
    pub fn abort_handle(&self) -> StreamAbort {
        StreamAbort::new(&self.control)
    }

    fn failed(&self) -> bool {
        matches!(self.control.outcome.get(), Some(Outcome::Aborted))
    }

    fn fail(&self, error: Error) -> io::Error {
        self.abort();
        io::Error::other(error)
    }

    fn poll_retirement(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // After the first CM cause, abort cannot wake closed() again. The
        // receive/finish waiter must not depend on another CQE to notice it.
        self.control.abort_waiter.register(cx.waker());
        if self.failed() {
            return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
        }
        if let Some(wait) = &mut self.retirement {
            let result = ready!(wait.as_mut().poll(cx));
            self.retirement = None;
            result.map_err(|error| self.fail(error))?;
        }
        Poll::Ready(Ok(()))
    }

    fn repost(&mut self, slot: RegisteredBuf) -> Result<()> {
        if self.control.qp.close_reason().is_some() {
            return Ok(());
        }
        match self.control.qp.try_submit(op::Recv::new(slot)) {
            Ok(ticket) => self.receives.push_back(ticket),
            Err(PostError::Rejected(Error::WouldBlock, op)) => {
                self.repost = Some(op.into_inner());
            }
            // Still deliver successful messages queued before disconnect.
            Err(PostError::Rejected(Error::ConnectionFault(_), _))
                if self.control.qp.is_closing() => {}
            Err(error) => return Err(post_error(error)),
        }
        Ok(())
    }

    // Return None only after collecting all posted slots. A CM event or an
    // unused flushed slot can precede dispatch of a successful receive.
    fn poll_receive(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<Option<RegisteredBuf>>> {
        while let Some(ticket) = self.receives.front_mut() {
            let (result, buf) = ready!(Pin::new(ticket).poll(cx));
            self.receives.pop_front();
            if flushed(&result) {
                continue;
            }
            match result.map_err(|error| self.fail(error))? {
                RecvEvent::Message { imm: None, .. } => return Poll::Ready(Ok(Some(buf))),
                _ => {
                    return Poll::Ready(Err(
                        self.fail(Error::ConnectionFault("expected a plain SEND"))
                    ));
                }
            }
        }
        Poll::Ready(Ok(None))
    }

    fn poll_required(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<RegisteredBuf>> {
        let next = match self.poll_receive(cx)? {
            Poll::Ready(next) => next,
            Poll::Pending => {
                ready!(self.poll_retirement(cx))?;
                ready!(self.poll_receive(cx))?
            }
        };
        match next {
            Some(buf) => Poll::Ready(Ok(buf)),
            None => {
                self.abort();
                Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()))
            }
        }
    }

    fn poll_bytes(
        &mut self,
        cx: &mut Context<'_>,
        capacity: usize,
        copy: impl FnOnce(&[u8]),
    ) -> Poll<io::Result<usize>> {
        if capacity == 0 || self.eof {
            return Poll::Ready(Ok(0));
        }
        if self.failed() {
            return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
        }
        if self.partial.is_none() {
            if let Some(slot) = self.repost.take() {
                self.repost(slot).map_err(|error| self.fail(error))?;
                if self.repost.is_some() {
                    cx.waker().wake_by_ref();
                    return Poll::Pending;
                }
            }
            let buf = ready!(self.poll_required(cx))?;
            if buf.is_empty() {
                // Never repost FIN. The connector already has a DRAINED slot.
                self.eof = true;
                return Poll::Ready(Ok(0));
            }
            self.partial = Some((buf, 0));
        }
        let (buf, offset) = self.partial.as_mut().unwrap();
        let n = capacity.min(buf.len() - *offset);
        copy(&buf.as_slice()[*offset..*offset + n]);
        *offset += n;
        if *offset == buf.len() {
            let (slot, _) = self.partial.take().unwrap();
            if let Err(error) = self.repost(slot) {
                // The bytes have already been copied into the caller's buffer.
                tracing::error!(%error, "SEND/RECV repost failed");
                self.abort();
            }
        }
        Poll::Ready(Ok(n))
    }

    fn poll_drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.failed() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        while let Some(ticket) = self.sends.front_mut() {
            match Pin::new(ticket).poll(cx) {
                Poll::Ready((Ok(()), _)) => {
                    self.sends.pop_front();
                }
                Poll::Ready((Err(error), _)) => return Poll::Ready(Err(self.fail(error))),
                Poll::Pending => return self.poll_send_failure(cx),
            }
        }
        Poll::Ready(Ok(()))
    }

    // A quarantined operation may never return its buffer.
    fn poll_send_failure(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let reason = ready!(self.closed.as_mut().poll(cx));
        self.abort();
        Poll::Ready(Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            format!("connection ended with outstanding SENDs: {reason:?}"),
        )))
    }

    fn poll_send(&mut self, cx: &mut Context<'_>, bufs: &[IoSlice<'_>]) -> Poll<io::Result<usize>> {
        if bufs.iter().all(|buf| buf.is_empty()) {
            return Poll::Ready(Ok(0));
        }
        if !matches!(self.phase, Phase::Open) || self.control.qp.close_reason().is_some() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        let drained = self.poll_drain(cx)?.is_ready();
        let (n, ticket) = ready!(self.poll_post(cx, bufs, drained))?;
        self.sends.push_back(ticket);
        Poll::Ready(Ok(n))
    }

    fn poll_post(
        &mut self,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
        drained: bool,
    ) -> Poll<io::Result<(usize, SendTicket)>> {
        // The oldest ticket wakes us on capacity pressure. With no outstanding
        // tickets only transient lock contention remains, which has no waker.
        let blocked = || {
            if drained {
                cx.waker().wake_by_ref();
            }
            Poll::Pending
        };
        let mut slot = match self.pool.try_acquire() {
            Ok(slot) => slot,
            Err(Error::WouldBlock) => return blocked(),
            Err(error) => return Poll::Ready(Err(self.fail(error))),
        };
        let capacity = slot.capacity();
        let n = super::gather(&mut slot, bufs, capacity).map_err(|error| self.fail(error))?;
        match self.control.qp.try_submit(op::Send::new(slot)) {
            Ok(ticket) => Poll::Ready(Ok((n, ticket))),
            Err(PostError::Rejected(Error::WouldBlock | Error::UncollectedResults, _)) => blocked(),
            Err(PostError::Rejected(error, _) | PostError::Fault(error)) => {
                Poll::Ready(Err(self.fail(error)))
            }
        }
    }

    fn check_trailing(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        if let Poll::Ready(Some(_)) = self.poll_receive(cx)? {
            return Err(self.fail(Error::ConnectionFault("unexpected SEND after FIN")));
        }
        Ok(())
    }

    fn poll_shutdown(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.failed() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if matches!(self.phase, Phase::Open) {
            self.phase = Phase::Sealed;
        }
        if matches!(self.phase, Phase::Sealed) {
            ready!(self.poll_drain(cx))?;
            if self.eof {
                // A DRAINED already visible before FIN submission is premature.
                self.check_trailing(cx)?;
            }
            let (_, ticket) = ready!(self.poll_post(cx, &[], true))?;
            self.phase = Phase::FinPosted(ticket);
        }
        if let Phase::FinPosted(ticket) = &mut self.phase {
            let Poll::Ready((result, _)) = Pin::new(ticket).poll(cx) else {
                return self.poll_send_failure(cx);
            };
            result.map_err(|error| self.fail(error))?;
            self.phase = Phase::FinSent;
        }
        Poll::Ready(Ok(()))
    }

    /// After reading EOF, finish local writes and the shutdown handshake,
    /// then wait for QP retirement. Returns `InvalidInput` before read EOF.
    /// Cancelling the wait preserves progress; both peers must resume it.
    /// Success describes this endpoint only, not the peer's final outcome.
    pub async fn finish(&mut self) -> io::Result<()> {
        if !self.eof {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "read through EOF before finish",
            ));
        }
        poll_fn(|cx| self.poll_shutdown(cx)).await?;
        if matches!(self.phase, Phase::Finished) {
            return Ok(());
        }
        if matches!(self.phase, Phase::FinSent) {
            match self.role {
                StreamRole::Connector => {
                    let buf = poll_fn(|cx| self.poll_required(cx)).await?;
                    if buf.as_slice() != [DRAINED] || self.control.qp.is_closing() {
                        return Err(
                            self.fail(Error::ConnectionFault("expected DRAINED before disconnect"))
                        );
                    }
                    self.control.qp.request_close();
                    self.phase = Phase::Closing;
                }
                StreamRole::Acceptor => {
                    let (_, ticket) = poll_fn(|cx| {
                        self.check_trailing(cx)?;
                        self.poll_post(cx, &[IoSlice::new(&[DRAINED])], true)
                    })
                    .await?;
                    self.phase = Phase::DrainedPosted(ticket);
                }
            }
        }
        poll_fn(|cx| self.poll_finish(cx)).await
    }

    fn poll_finish(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // Peer disconnect can overtake the acceptor's last SEND CQE. Require
        // its actual success, and check for extra messages even during drain.
        let retirement = self.poll_retirement(cx)?;
        self.check_trailing(cx)?;
        if let Phase::DrainedPosted(ticket) = &mut self.phase {
            let (result, _) = ready!(Pin::new(ticket).poll(cx));
            result.map_err(|error| self.fail(error))?;
            self.phase = Phase::Closing;
        }
        ready!(retirement);
        if !self.receives.is_empty() {
            return Poll::Pending;
        }
        let expected = match self.role {
            StreamRole::Connector => CloseReason::LocalClose,
            StreamRole::Acceptor => CloseReason::PeerDisconnected,
        };
        if self.control.qp.close_reason() != Some(expected) {
            return Poll::Ready(Err(
                self.fail(Error::ConnectionFault("unexpected disconnect"))
            ));
        }
        if self.control.outcome.set(Outcome::Finished).is_err() {
            return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
        }
        self.phase = Phase::Finished;
        Poll::Ready(Ok(()))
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
    async fn abort_wakes_finish_after_close_without_waiting_for_retirement() {
        use crate::v3::driver::tests::{CM_REMOVAL, cm_fixture};
        use crate::v3::{CompletionMode, RdmaDriver, TokioReactor};
        use futures::{AsyncReadExt, AsyncWriteExt, FutureExt};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::task::{Wake, Waker};

        struct Signal(AtomicBool);
        impl Wake for Signal {
            fn wake(self: Arc<Self>) {
                self.0.store(true, Ordering::Release);
            }
        }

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
                let listener = handle.listen(SocketAddr::new(addr.ip(), 0)).await.unwrap();
                let config = SendRecvConfig::default();
                let role = StreamRole::Connector;
                let depths = config.queue_depths(role).unwrap();
                let prepared = handle
                    .prepare_connect(listener.local_addr(), depths)
                    .await
                    .unwrap();
                // As in the export retirement test, hold the last verbs QP owner.
                let last = prepared.0.submitter.upgrade().unwrap();
                let (mut client, mut server) = tokio::try_join!(
                    SendRecvStream::establish(prepared, config, depths, role),
                    SendRecvStream::accept(&listener, config)
                )
                .unwrap();
                tokio::try_join!(client.close(), server.close()).unwrap();
                assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
                assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
                let abort = client.abort_handle();
                let qp = client.control.qp.clone();
                let mut finish = std::pin::pin!(client.finish());
                tokio::select! {
                    result = &mut finish => panic!("retired with live owner: {result:?}"),
                    result = server.finish() => result.unwrap(),
                }
                assert_eq!(qp.closed().await, CloseReason::LocalClose);
                let signal = Arc::new(Signal(AtomicBool::new(false)));
                let waker = Waker::from(signal.clone());
                assert!(
                    finish
                        .as_mut()
                        .poll(&mut Context::from_waker(&waker))
                        .is_pending()
                );
                assert!(abort.abort());
                assert!(signal.0.load(Ordering::Acquire));
                assert_eq!(
                    finish.await.unwrap_err().kind(),
                    io::ErrorKind::ConnectionAborted
                );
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
                let listener = server.listen(SocketAddr::new(addr.ip(), 0)).await.unwrap();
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
                        let prepared = match role {
                            StreamRole::Connector => {
                                client
                                    .prepare_connect(listener.local_addr(), depths)
                                    .await?
                            }
                            StreamRole::Acceptor => listener.prepare_accept(depths).await?,
                        };
                        let registry = prepared.0.submitter.upgrade().unwrap().registry.clone();
                        let stream =
                            SendRecvStream::establish(prepared, config, depths, role).await?;
                        Ok((stream, registry))
                    };
                    let sender = async {
                        match role {
                            StreamRole::Connector => {
                                SendRecvStream::accept(&listener, config).await
                            }
                            StreamRole::Acceptor => {
                                SendRecvStream::connect(&client, listener.local_addr(), config)
                                    .await
                            }
                        }
                    };
                    let ((mut receiver, registry), mut sender) =
                        tokio::try_join!(receiver, sender).unwrap();
                    receiver.close().await.unwrap();
                    let mut byte = [0];
                    let posted = sender.receives.len();
                    assert_eq!(sender.read(&mut byte).await.unwrap(), 0);
                    assert_eq!(sender.receives.len(), posted - 1);
                    sender.write_all(b"ab").await.unwrap();
                    receiver.read_exact(&mut byte).await.unwrap();
                    assert_eq!(byte, [b'a']);

                    // Hold the one free operation slot without posting a hardware WR.
                    let buf = RegisteredBuf::register(receiver.control.qp.pd(), vec![0]).unwrap();
                    let hold = registry
                        .try_register(op::Recv::new(buf))
                        .map_err(|(e, _)| e)
                        .unwrap();
                    receiver.read_exact(&mut byte).await.unwrap();
                    assert_eq!(byte, [b'b']);
                    assert!(receiver.repost.is_some());
                    sender.write_all(b"cd").await.unwrap();
                    sender.close().await.unwrap();
                    if sender.role == StreamRole::Acceptor {
                        // Require even DRAINED to complete before retrying the repost.
                        poll_fn(|cx| {
                            assert!(
                                std::pin::pin!(sender.finish())
                                    .as_mut()
                                    .poll(cx)
                                    .is_pending()
                            );
                            if matches!(sender.phase, Phase::Closing) {
                                Poll::Ready(())
                            } else {
                                Poll::Pending
                            }
                        })
                        .await;
                    }
                    for _ in 0..2 {
                        assert!(receiver.read(&mut byte).now_or_never().is_none());
                        assert_eq!(receiver.receives.len(), depths.recv as usize - 1);
                    }
                    drop(hold.unposted().unwrap());
                    let mut tail = Vec::new();
                    receiver.read_to_end(&mut tail).await.unwrap();
                    assert_eq!(tail, b"cd");
                    assert_eq!(receiver.receives.len(), depths.recv as usize - 1);
                    assert!(receiver.repost.is_none());
                    tokio::try_join!(receiver.finish(), sender.finish()).unwrap();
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
