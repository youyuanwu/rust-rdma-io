//! RDMA stream with tokio::io traits and tonic `Connected` implementation.

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};

use rdma_io::v3::stream::{CreditRingStream, ReadRingStream, SendRecvStream};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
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
    };
}

posted_stream!(SendRecvStream);
posted_stream!(ReadRingStream);
posted_stream!(CreditRingStream);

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
