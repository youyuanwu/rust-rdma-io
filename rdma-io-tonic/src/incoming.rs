//! Incoming RDMA connections for tonic servers.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures_util::stream::{self, BoxStream, Stream, StreamExt};

use crate::TokioRdmaStream;

/// A sequence of v3 streams for [`tonic::transport::Server::serve_with_incoming`].
pub struct RdmaIncoming<S>(BoxStream<'static, io::Result<TokioRdmaStream<S>>>);

impl<S: Send + 'static> RdmaIncoming<S>
where
    TokioRdmaStream<S>: From<S>,
{
    /// Accept one connection at a time. A failed connection yields a
    /// `ConnectionAborted` I/O error with the original error as its source.
    /// Only [`rdma_io::Error::ListenerClosed`] ends the stream after the error.
    pub fn new<F, Fut>(accept: F) -> Self
    where
        F: FnMut() -> Fut + Send + 'static,
        Fut: Future<Output = rdma_io::Result<S>> + Send + 'static,
    {
        Self(
            stream::unfold(Some(accept), |accept| async move {
                let mut accept = accept?;
                match accept().await {
                    Ok(stream) => Some((Ok(stream.into()), Some(accept))),
                    Err(e @ rdma_io::Error::ListenerClosed(_)) => {
                        Some((Err(io::Error::other(e)), None))
                    }
                    Err(e) => {
                        // tonic-tls treats non-I/O errors as fatal. Yield so a
                        // synchronously failing factory cannot starve shutdown.
                        tokio::task::yield_now().await;
                        Some((
                            Err(io::Error::new(io::ErrorKind::ConnectionAborted, e)),
                            Some(accept),
                        ))
                    }
                }
            })
            .boxed(),
        )
    }

    /// End the stream after the first error instead of accepting another peer.
    pub fn fail_fast<F, Fut>(accept: F) -> Self
    where
        F: FnMut() -> Fut + Send + 'static,
        Fut: Future<Output = rdma_io::Result<S>> + Send + 'static,
    {
        Self(
            stream::try_unfold(accept, |mut accept| async move {
                let stream = accept().await.map_err(io::Error::other)?;
                Ok(Some((stream.into(), accept)))
            })
            .boxed(),
        )
    }
}

impl<S> Stream for RdmaIncoming<S> {
    type Item = io::Result<TokioRdmaStream<S>>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_next_unpin(cx)
    }
}

#[cfg(feature = "tls")]
impl<S> tonic_tls::Incoming for RdmaIncoming<S>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin + 'static,
{
    type Io = TokioRdmaStream<S>;
    type Error = io::Error;
}

#[cfg(test)]
mod tests {
    use super::*;
    use rdma_io::Error;
    use rdma_io::v3::stream::SendRecvStream;

    fn failed_peer_then_shutdown() -> RdmaIncoming<SendRecvStream> {
        let mut failures = [
            Error::ConnectionFault("peer disconnected during setup"),
            Error::ListenerClosed("driver stopped"),
        ]
        .into_iter();
        RdmaIncoming::new(move || std::future::ready(Err(failures.next().unwrap())))
    }

    #[tokio::test]
    async fn peer_failure_does_not_end_incoming() {
        let mut incoming = failed_peer_then_shutdown();
        let peer = incoming.next().await.unwrap().unwrap_err();
        assert_eq!(peer.kind(), io::ErrorKind::ConnectionAborted);
        assert!(matches!(
            peer.get_ref().unwrap().downcast_ref::<Error>(),
            Some(Error::ConnectionFault(_))
        ));
        let closed = incoming.next().await.unwrap().unwrap_err();
        assert!(matches!(
            closed.get_ref().unwrap().downcast_ref::<Error>(),
            Some(Error::ListenerClosed(_))
        ));
        assert!(incoming.next().await.is_none());
    }

    #[cfg(feature = "tls")]
    #[tokio::test]
    async fn tls_retries_peer_failure_but_not_listener_shutdown() {
        use openssl::ssl::{SslAcceptor, SslMethod};
        let acceptor = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server())
            .unwrap()
            .build();
        let mut tls = tonic_tls::openssl::TlsIncoming::new(failed_peer_then_shutdown(), acceptor);
        let closed = tls.next().await.unwrap().unwrap_err();
        assert!(closed.to_string().contains("driver stopped"));
        assert!(tls.next().await.is_none());
    }
}
