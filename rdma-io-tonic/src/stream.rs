//! RDMA stream with tokio::io traits and tonic `Connected` implementation.

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};

use rdma_io::v3::stream::{
    CreditRingProgress, CreditRingStream, ReadRingProgress, ReadRingStream, SendRecvStream,
    StreamAbort,
};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::sync::oneshot;
use tonic::transport::server::Connected;

/// A v3 stream with tonic metadata and socket-style flush semantics.
///
/// Successful writes have already been posted. Flush checks for ready errors
/// but does not wait for local completions. Shutdown still drains writes.
pub struct TokioRdmaStream<S> {
    inner: S,
    peer_addr: Option<SocketAddr>,
}

impl<S> std::fmt::Debug for TokioRdmaStream<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokioRdmaStream")
            .field("peer_addr", &self.peer_addr)
            .finish()
    }
}

// Only streams that post all accepted bytes can use this flush contract.
macro_rules! posted_stream {
    ($stream:ty) => {
        impl From<$stream> for TokioRdmaStream<$stream> {
            fn from(inner: $stream) -> Self {
                Self {
                    peer_addr: inner.peer_addr(),
                    inner,
                }
            }
        }

        impl From<Handoff<$stream>> for TokioRdmaStream<Handoff<$stream>> {
            fn from(mut inner: Handoff<$stream>) -> Self {
                Self {
                    peer_addr: inner.inner().peer_addr(),
                    inner,
                }
            }
        }
    };
}

posted_stream!(SendRecvStream);
posted_stream!(ReadRingStream);
posted_stream!(CreditRingStream);

/// Transfer a released adapter's stream to a caller-driven drain future.
/// Drive the future immediately and bound its lifetime, including time
/// spent waiting for the adapter. No task is spawned on drop.
pub struct Handoff<S> {
    owned: Option<(S, oneshot::Sender<S>)>,
    abort: StreamAbort,
}

impl<S> Handoff<S> {
    fn reserve(stream: S, abort: StreamAbort) -> (Self, oneshot::Receiver<S>) {
        let (tx, rx) = oneshot::channel();
        (
            Self {
                owned: Some((stream, tx)),
                abort,
            },
            rx,
        )
    }

    /// Abort before or after adapter release, without keeping the QP alive.
    pub fn abort_handle(&self) -> StreamAbort {
        self.abort.clone()
    }

    fn inner(&mut self) -> &mut S {
        &mut self.owned.as_mut().expect("live adapter").0
    }
}

impl<S> Drop for Handoff<S> {
    fn drop(&mut self) {
        if let Some((stream, tx)) = self.owned.take()
            && let Err(_stream) = tx.send(stream)
        {
            self.abort.abort();
        }
    }
}

async fn drain<S: AsyncRead + AsyncWrite + Unpin>(rx: oneshot::Receiver<S>) -> rdma_io::Result<S> {
    let stream = rx
        .await
        .map_err(|_| rdma_io::Error::ConnectionFault("stream handoff lost"))?;
    let (mut reader, mut writer) = tokio::io::split(stream);
    let mut sink = tokio::io::sink();
    tokio::try_join!(writer.shutdown(), tokio::io::copy(&mut reader, &mut sink))?;
    Ok(reader.unsplit(writer))
}

impl Handoff<SendRecvStream> {
    /// Return the factory result and a caller-driven shutdown future. No
    /// protocol work is required until the adapter releases the stream.
    pub fn new(stream: SendRecvStream) -> (Self, impl Future<Output = rdma_io::Result<()>>) {
        let abort = stream.abort_handle();
        let (adapter, rx) = Self::reserve(stream, abort);
        (adapter, async move {
            drain(rx).await?.finish().await?;
            Ok(())
        })
    }
}

macro_rules! supervised_ring {
    ($stream:ty, $progress:ty) => {
        impl Handoff<$stream> {
            /// Return the factory result and a future driving both the ring
            /// protocol and, after adapter release, transport shutdown.
            pub fn new(
                (stream, progress): ($stream, $progress),
            ) -> (Self, impl Future<Output = rdma_io::Result<()>>) {
                let abort = stream.abort_handle();
                let (adapter, rx) = Self::reserve(stream, abort);
                let task = async move {
                    let finish = async move {
                        drain(rx).await?.finish().await?;
                        Ok(())
                    };
                    tokio::try_join!(progress, finish)?;
                    Ok(())
                };
                (adapter, task)
            }
        }
    };
}

supervised_ring!(ReadRingStream, ReadRingProgress);
supervised_ring!(CreditRingStream, CreditRingProgress);

impl<S: AsyncRead + Unpin> AsyncRead for Handoff<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(self.inner()).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Handoff<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(self.inner()).poll_write(cx, buf)
    }

    fn is_write_vectored(&self) -> bool {
        self.owned
            .as_ref()
            .expect("live adapter")
            .0
            .is_write_vectored()
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(self.inner()).poll_write_vectored(cx, bufs)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(self.inner()).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(self.inner()).poll_shutdown(cx)
    }
}

impl<S> TokioRdmaStream<S> {
    /// Get the peer's socket address.
    pub fn peer_addr(&self) -> Option<SocketAddr> {
        self.peer_addr
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for TokioRdmaStream<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for TokioRdmaStream<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn is_write_vectored(&self) -> bool {
        // Advertise vectored writes so hyper/h2 hand us gathered frame slices
        // (header + payload) in one call; the inner stream coalesces them into
        // a single RDMA send.
        self.inner.is_write_vectored()
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write_vectored(cx, bufs)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // OpenSSL treats WouldBlock from BIO_flush during handshake as fatal.
        match Pin::new(&mut self.get_mut().inner).poll_flush(cx) {
            Poll::Pending => Poll::Ready(Ok(())),
            ready => ready,
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

/// Connection metadata for RDMA streams.
///
/// Accessible via `Request::extensions().get::<RdmaConnectInfo>()` in tonic
/// handlers.
#[derive(Clone, Debug)]
pub struct RdmaConnectInfo {
    /// Remote address of the RDMA peer (if available).
    pub remote_addr: Option<SocketAddr>,
}

impl<S> Connected for TokioRdmaStream<S> {
    type ConnectInfo = RdmaConnectInfo;

    fn connect_info(&self) -> Self::ConnectInfo {
        RdmaConnectInfo {
            remote_addr: self.peer_addr,
        }
    }
}
