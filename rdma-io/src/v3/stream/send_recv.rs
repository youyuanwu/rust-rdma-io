use std::collections::VecDeque;
use std::io::{self, IoSlice};
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use futures::future::BoxFuture;
use futures::stream::{self, BoxStream, StreamExt};
use futures_io::{AsyncRead, AsyncWrite};

use crate::v3::{
    CloseReason, ConnectionOptions, DriverHandle, Listener, PoolConfig, PostError, QueueDepths,
    QueuePair, RdmaBuf, RdmaBufMut, ReceivedBuf, RegisteredBuf, RegisteredBufPool, Submitted, op,
};
use crate::{Error, Result};

/// Each local pool requests one work queue entry per buffer. There is no
/// negotiation: each sender's buffer size must fit the peer's receive buffers.
/// For pipelined echo, allow two receive windows on both peers because the
/// driver may not repost released buffers until after the next burst.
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
        if !(1..=i32::MAX as usize / 2).contains(&depth) {
            return Err(Error::InvalidArg("invalid stream pipeline depth".into()));
        }

        let mut config = Self::default();
        config.send.buffer_count = depth + 1;
        config.recv.buffer_count = (depth * 2).max(8);
        Ok(config)
    }

    fn options(self) -> Result<ConnectionOptions> {
        for pool in [self.send, self.recv] {
            if !(1..=i32::MAX as usize).contains(&pool.buffer_count)
                || !(1..=u32::MAX as usize).contains(&pool.buffer_size)
            {
                return Err(Error::InvalidArg(format!("invalid stream pool: {pool:?}")));
            }
        }
        Ok(ConnectionOptions {
            depths: QueueDepths {
                send: self.send.buffer_count as u32,
                recv: self.recv.buffer_count as u32,
            },
            receive_pool: Some(self.recv),
        })
    }
}

/// An ordered byte stream over plain RC SEND/RECV, with no wire framing.
///
/// Keep the caller's v3 driver running. Writes post one SEND and may accept
/// a prefix. Flush waits for local completions, not peer consumption. Close
/// drains writes and disconnects the entire QP; there is no half-close.
/// Dropping without closing requests abort. Keep reading while writing on
/// both peers: unread data eventually exhausts the bounded receive pools.
pub struct SendRecvStream {
    qp: QueuePair,
    pool: RegisteredBufPool,
    sends: VecDeque<Submitted<op::Send<RegisteredBuf>>>,
    incoming: BoxStream<'static, Result<ReceivedBuf>>,
    partial: Option<(ReceivedBuf, usize)>,
    closed: BoxFuture<'static, CloseReason>,
    closing: Option<BoxFuture<'static, Result<()>>>,
    failed: bool,
}

impl SendRecvStream {
    /// Remote address supplied by RDMA CM.
    pub fn peer_addr(&self) -> Option<SocketAddr> {
        self.qp.peer_addr()
    }

    /// Connect with managed receives posted before the handshake.
    pub async fn connect(
        driver: &DriverHandle,
        addr: SocketAddr,
        config: SendRecvConfig,
    ) -> Result<Self> {
        let qp = driver.connect_with(addr, config.options()?).await?;
        Self::new(qp, config.send)
    }

    /// Accept one connection with managed receives posted before the handshake.
    pub async fn accept(listener: &Listener, config: SendRecvConfig) -> Result<Self> {
        let qp = listener.accept_with(config.options()?).await?;
        Self::new(qp, config.send)
    }

    fn new(qp: QueuePair, send: PoolConfig) -> Result<Self> {
        let pool = RegisteredBufPool::new(qp.pd(), send)?;
        // Wait for the inbox to drain, not just the disconnect event: the
        // driver may still deliver successful receives during teardown.
        let incoming = stream::try_unfold(qp.clone(), |qp| async move {
            match qp.recv().await {
                Ok(buf) => Ok(Some((buf, qp))),
                Err(Error::ConnectionFault(_))
                    if matches!(
                        qp.close_reason(),
                        Some(CloseReason::LocalClose | CloseReason::PeerDisconnected)
                    ) =>
                {
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        })
        .fuse()
        .boxed();
        let observer = qp.clone();
        Ok(Self {
            qp,
            pool,
            sends: VecDeque::new(),
            incoming,
            partial: None,
            closed: Box::pin(async move { observer.closed().await }),
            closing: None,
            failed: false,
        })
    }

    fn fail(&mut self, error: Error) -> io::Error {
        self.failed = true;
        self.qp.abort();
        io::Error::other(error)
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
        if self.failed {
            return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
        }
        if self.partial.is_none() {
            match ready!(self.incoming.poll_next_unpin(cx)) {
                None => return Poll::Ready(Ok(0)),
                Some(Err(error)) => return Poll::Ready(Err(self.fail(error))),
                Some(Ok(buf)) if buf.is_empty() => {
                    // An empty SEND is not EOF. Yield before trying another.
                    cx.waker().wake_by_ref();
                    return Poll::Pending;
                }
                Some(Ok(buf)) => self.partial = Some((buf, 0)),
            }
        }
        let (buf, offset) = self.partial.as_mut().unwrap();
        let n = capacity.min(buf.len() - *offset);
        copy(&buf.as_slice()[*offset..*offset + n]);
        *offset += n;
        if *offset == buf.len() {
            self.partial = None;
        }
        Poll::Ready(Ok(n))
    }

    fn poll_drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.failed {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        while let Some(ticket) = self.sends.front_mut() {
            match Pin::new(ticket).poll(cx) {
                Poll::Ready((Ok(()), _)) => {
                    self.sends.pop_front();
                }
                Poll::Ready((Err(error), _)) => return Poll::Ready(Err(self.fail(error))),
                Poll::Pending => {
                    // A quarantined operation may never return its buffer.
                    let reason = ready!(self.closed.as_mut().poll(cx));
                    self.failed = true;
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        format!("connection ended with outstanding SENDs: {reason:?}"),
                    )));
                }
            }
        }
        Poll::Ready(Ok(()))
    }

    fn poll_send(&mut self, cx: &mut Context<'_>, bufs: &[IoSlice<'_>]) -> Poll<io::Result<usize>> {
        if bufs.iter().all(|buf| buf.is_empty()) {
            return Poll::Ready(Ok(0));
        }
        if self.closing.is_some() || self.qp.close_reason().is_some() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        let drained = self.poll_drain(cx)?;
        // The oldest ticket wakes us on capacity pressure. With no outstanding
        // tickets only transient lock contention remains, which has no waker.
        let blocked = || {
            if drained.is_ready() {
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
        let n = super::gather(&mut slot, bufs, capacity).map_err(io::Error::other)?;
        match self.qp.try_submit(op::Send::new(slot)) {
            Ok(ticket) => {
                self.sends.push_back(ticket);
                Poll::Ready(Ok(n))
            }
            Err(PostError::Rejected(Error::WouldBlock | Error::UncollectedResults, _)) => blocked(),
            Err(PostError::Rejected(error, _) | PostError::Fault(error)) => {
                Poll::Ready(Err(self.fail(error)))
            }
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

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        this.closing.get_or_insert_with(|| {
            let qp = this.qp.clone();
            Box::pin(async move { qp.close().await })
        });
        ready!(this.poll_drain(cx))?;
        match this.qp.close_reason() {
            Some(CloseReason::LocalClose | CloseReason::PeerDisconnected) => {
                return Poll::Ready(Ok(()));
            }
            Some(_) => return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
            None => {}
        }
        this.closing
            .as_mut()
            .unwrap()
            .as_mut()
            .poll(cx)
            .map_err(io::Error::other)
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
        let max = i32::MAX as usize / 2;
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
    }
}
