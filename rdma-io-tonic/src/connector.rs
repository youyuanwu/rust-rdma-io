//! RDMA connector for tonic client integration.

use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::task::{Context, Poll};

use http::Uri;
use hyper_util::rt::TokioIo;
use tower_service::Service;

use crate::stream::TokioRdmaStream;

/// A v3 stream factory for [`tonic::transport::Endpoint::connect_with_connector`].
#[derive(Clone)]
pub struct RdmaConnector<F>(F);

impl<F, Fut, S> RdmaConnector<F>
where
    F: Fn(SocketAddr) -> Fut,
    Fut: Future<Output = rdma_io::Result<S>>,
    TokioRdmaStream<S>: From<S>,
{
    /// The factory receives the endpoint URI's numeric IP and port.
    pub fn new(connect: F) -> Self {
        Self(connect)
    }
}

impl<F, Fut, S> Service<Uri> for RdmaConnector<F>
where
    F: Fn(SocketAddr) -> Fut + Clone + Send + 'static,
    Fut: Future<Output = rdma_io::Result<S>> + Send,
    TokioRdmaStream<S>: From<S>,
{
    type Response = TokioIo<TokioRdmaStream<S>>;
    type Error = rdma_io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, uri: Uri) -> Self::Future {
        let connect = self.0.clone();
        Box::pin(async move {
            let addr = uri_to_socket_addr(&uri)?;
            Ok(TokioIo::new(connect(addr).await?.into()))
        })
    }
}

#[cfg(feature = "tls")]
impl<F, Fut, S> tonic_tls::Transport for RdmaConnector<F>
where
    F: Fn(SocketAddr) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = rdma_io::Result<S>> + Send,
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin + 'static,
    TokioRdmaStream<S>: From<S>,
{
    type Io = TokioRdmaStream<S>;
    type Error = rdma_io::Error;

    async fn connect(&self, uri: &Uri) -> rdma_io::Result<Self::Io> {
        (self.0)(uri_to_socket_addr(uri)?).await.map(Into::into)
    }
}

/// Extract a `SocketAddr` from a URI's authority (host:port).
fn uri_to_socket_addr(uri: &Uri) -> Result<SocketAddr, rdma_io::Error> {
    let host = uri
        .host()
        .ok_or_else(|| rdma_io::Error::InvalidArg("URI has no host".into()))?;
    let port = uri
        .port_u16()
        .ok_or_else(|| rdma_io::Error::InvalidArg("URI has no port".into()))?;
    // Strip brackets from IPv6 addresses (http::Uri includes them)
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let ip: IpAddr = host
        .parse()
        .map_err(|e| rdma_io::Error::InvalidArg(format!("invalid host IP: {e}")))?;
    Ok(SocketAddr::new(ip, port))
}
