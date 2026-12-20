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
use rdma_io_tonic::{Handoff, RdmaConnector, RdmaIncoming, TokioRdmaStream};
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
    let build = || {
        let (handle, driver) = RdmaDriver::builder()
            .reactor(TokioReactor)
            .build(ctx.clone())
            .unwrap();
        (handle, tokio::spawn(driver.run()))
    };
    let (client_driver, client_progress) = build();
    let (server_driver, server_progress) = build();
    let listener = retry_addr_in_use("tonic listen", || server_driver.listen(bind_addr()))
        .await
        .unwrap();
    let addr = connect_addr_for(Some(listener.local_addr()));
    let listener = Arc::new(listener);
    let driver = client_driver.clone();
    let tasks = Arc::new(Mutex::new(JoinSet::new()));

    macro_rules! supervised {
        ($stream:ty, $config:expr, $pair:path) => {{
            let server_tasks = tasks.clone();
            let incoming = RdmaIncoming::new(move || {
                let listener = listener.clone();
                let tasks = server_tasks.clone();
                async move {
                    let (stream, progress) = $pair(<$stream>::accept(&listener, $config).await?);
                    tasks.lock().unwrap().spawn(progress);
                    Ok(stream)
                }
            });
            let client_tasks = tasks.clone();
            let connector = RdmaConnector::new(move |addr| {
                let driver = driver.clone();
                let tasks = client_tasks.clone();
                async move {
                    let connection = retry_addr_in_use("tonic connect", || {
                        <$stream>::connect(&driver, addr, $config)
                    })
                    .await?;
                    let (stream, progress) = $pair(connection);
                    tasks.lock().unwrap().spawn(progress);
                    Ok(stream)
                }
            });
            exercise(addr, incoming, connector, tls, case).await
        }};
    }

    let server = match protocol {
        Protocol::SendRecv(config) => supervised!(SendRecvStream, config, Handoff::new),
        Protocol::CreditRing => supervised!(
            CreditRingStream,
            CreditRingConfig::default(),
            std::convert::identity
        ),
        Protocol::ReadRing => supervised!(
            ReadRingStream,
            ReadRingConfig::default(),
            std::convert::identity
        ),
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut tasks = std::mem::take(&mut *tasks.lock().unwrap());
        while let Some(result) = tasks.join_next().await {
            result.unwrap().unwrap();
        }
        client_driver.shutdown();
        client_progress.await.unwrap().unwrap();
        server_driver.shutdown();
        server.await.unwrap().unwrap();
        server_progress.await.unwrap().unwrap();
    })
    .await
    .expect("RDMA progress did not stop");
}

async fn exercise<S, F, Fut>(
    addr: SocketAddr,
    incoming: RdmaIncoming<S>,
    connector: RdmaConnector<F>,
    tls: Option<(SslAcceptor, SslConnector)>,
    case: impl AsyncFnOnce(GreeterClient<Channel>),
) -> tokio::task::JoinHandle<Result<(), tonic::transport::Error>>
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
    case(GreeterClient::new(channel)).await;
    server
}
