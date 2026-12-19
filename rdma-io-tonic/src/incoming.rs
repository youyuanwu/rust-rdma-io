//! Incoming RDMA connections for tonic servers.

use std::pin::Pin;
use std::task::{Context, Poll};

use futures_util::stream::{self, BoxStream, Stream, StreamExt};

use crate::TokioRdmaStream;

/// A sequence of v3 streams for [`tonic::transport::Server::serve_with_incoming`].
pub struct RdmaIncoming<S>(BoxStream<'static, rdma_io::Result<TokioRdmaStream<S>>>);

impl<S: Send + 'static> RdmaIncoming<S>
where
    TokioRdmaStream<S>: From<S>,
{
    /// Accept one connection at a time. A factory error is yielded once and
    /// ends the stream; handle any retryable setup errors inside the factory.
    pub fn new<F, Fut>(accept: F) -> Self
    where
        F: FnMut() -> Fut + Send + 'static,
        Fut: Future<Output = rdma_io::Result<S>> + Send + 'static,
    {
        Self(
            stream::try_unfold(accept, |mut accept| async move {
                let stream = accept().await?;
                Ok(Some((stream.into(), accept)))
            })
            .boxed(),
        )
    }
}

impl<S> Stream for RdmaIncoming<S> {
    type Item = rdma_io::Result<TokioRdmaStream<S>>;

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
    type Error = rdma_io::Error;
}
