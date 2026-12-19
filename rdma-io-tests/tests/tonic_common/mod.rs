use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use openssl::ssl::{SslAcceptor, SslConnector};
use rdma_io::device::Context;
use rdma_io::v3::stream::{
    CreditRingConfig, CreditRingStream, ReadRingConfig, ReadRingStream, SendRecvConfig,
    SendRecvStream,
};
use rdma_io::v3::{RdmaDriver, TokioReactor};
use rdma_io_tests::greeter_service::{GreeterClient, GreeterServer, MyGreeter};
use rdma_io_tests::test_helpers::{bind_addr, connect_addr_for, retry_addr_in_use};
use rdma_io_tonic::{RdmaConnector, RdmaIncoming, TokioRdmaStream};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::task::JoinSet;
use tonic::transport::{Channel, Endpoint, Server};

pub enum Protocol {
    SendRecv(SendRecvConfig),
    CreditRing,
    ReadRing,
}

pub async fn run(
    ctx: Arc<Context>,
    protocol: Protocol,
    tls: Option<(SslAcceptor, SslConnector)>,
    case: impl AsyncFnOnce(GreeterClient<Channel>),
) {
    let (handle, driver) = RdmaDriver::builder()
        .reactor(TokioReactor)
        .build(ctx)
        .unwrap();
    let progress = tokio::spawn(driver.run());
    let listener = retry_addr_in_use("tonic listen", || handle.listen(bind_addr()))
        .await
        .unwrap();
    let addr = connect_addr_for(Some(listener.local_addr()));
    let listener = Arc::new(listener);
    let driver = handle.clone();
    let tasks = Arc::new(Mutex::new(JoinSet::new()));

    macro_rules! ring {
        ($stream:ty, $config:expr) => {{
            let server_tasks = tasks.clone();
            let incoming = RdmaIncoming::new(move || {
                let listener = listener.clone();
                let tasks = server_tasks.clone();
                async move {
                    let (stream, progress) = <$stream>::accept(&listener, $config).await?;
                    tasks.lock().unwrap().spawn(progress);
                    Ok(stream)
                }
            });
            let client_tasks = tasks.clone();
            let connector = RdmaConnector::new(move |addr| {
                let driver = driver.clone();
                let tasks = client_tasks.clone();
                async move {
                    let (stream, progress) = <$stream>::connect(&driver, addr, $config).await?;
                    tasks.lock().unwrap().spawn(progress);
                    Ok(stream)
                }
            });
            exercise(addr, incoming, connector, tls, case, &handle).await
        }};
    }

    let channel = match protocol {
        Protocol::SendRecv(config) => {
            let incoming = RdmaIncoming::new(move || {
                let listener = listener.clone();
                async move { SendRecvStream::accept(&listener, config).await }
            });
            let connector = RdmaConnector::new(move |addr| {
                let driver = driver.clone();
                async move {
                    retry_addr_in_use("tonic connect", || {
                        SendRecvStream::connect(&driver, addr, config)
                    })
                    .await
                }
            });
            exercise(addr, incoming, connector, tls, case, &handle).await
        }
        Protocol::CreditRing => ring!(CreditRingStream, CreditRingConfig::default()),
        Protocol::ReadRing => ring!(ReadRingStream, ReadRingConfig::default()),
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        progress.await.unwrap().unwrap();
        let mut tasks = std::mem::take(&mut *tasks.lock().unwrap());
        while let Some(result) = tasks.join_next().await {
            result.unwrap().unwrap();
        }
    })
    .await
    .expect("RDMA progress did not stop");
    drop(channel);
}

async fn exercise<S, F, Fut>(
    addr: SocketAddr,
    incoming: RdmaIncoming<S>,
    connector: RdmaConnector<F>,
    tls: Option<(SslAcceptor, SslConnector)>,
    case: impl AsyncFnOnce(GreeterClient<Channel>),
    handle: &rdma_io::v3::DriverHandle,
) -> Channel
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    F: Fn(SocketAddr) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = rdma_io::Result<S>> + Send + 'static,
    TokioRdmaStream<S>: From<S>,
{
    let router = Server::builder().add_service(GreeterServer::new(MyGreeter));
    let (server, channel) = if let Some((acceptor, ssl)) = tls {
        let incoming = tonic_tls::openssl::TlsIncoming::new(incoming, acceptor);
        let server = tokio::spawn(router.serve_with_incoming(incoming));
        let connector =
            tonic_tls::openssl::TlsConnector::new(connector, ssl, addr.ip().to_string());
        let channel = Endpoint::from_shared(format!("https://{addr}"))
            .unwrap()
            .connect_with_connector(connector)
            .await
            .unwrap();
        (server, channel)
    } else {
        let server = tokio::spawn(router.serve_with_incoming(incoming));
        let channel = Endpoint::from_shared(format!("http://{addr}"))
            .unwrap()
            .connect_with_connector(connector)
            .await
            .unwrap();
        (server, channel)
    };
    // These tests cover RPC delivery, not HTTP/2 half-close (#99). Stop
    // both idle QPs together before dropping either endpoint can abort one.
    case(GreeterClient::new(channel.clone())).await;
    handle.shutdown();
    tokio::time::timeout(Duration::from_secs(10), server)
        .await
        .expect("tonic shutdown timed out")
        .unwrap()
        .unwrap();
    channel
}
