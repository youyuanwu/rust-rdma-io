//! One cross-host SEND/RECV connection, driven by tests/e2e/playbooks/stream_smoke.yml.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use openssl::ssl::{SslAcceptor, SslConnector, SslFiletype, SslMethod};
use rdma_io::v3::stream::{SendRecvConfig, SendRecvDriver, SendRecvStream, StreamRole};
use rdma_io::v3::{CompletionMode, RdmaDriver, TokioReactor, resolve_context};
use rdma_io_tests::greeter_service::{GreeterClient, GreeterServer, HelloRequest, MyGreeter};
use rdma_io_tonic::{RdmaConnector, RdmaIncoming};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tonic::transport::{Endpoint, Server};
use tonic_tls::openssl::{TlsConnector, TlsIncoming};

type Result = std::result::Result<(), Box<dyn std::error::Error + Send + Sync>>;

async fn echo(mut stream: SendRecvStream, role: StreamRole) -> Result {
    let mut buf = [0; 64];
    for seq in 1..=32 {
        let payload = [seq; 64];
        if role == StreamRole::Connector {
            stream.write_all(&payload).await?;
        }
        stream.read_exact(&mut buf).await?;
        if buf != payload {
            return Err(format!("incorrect echo payload at request {seq}").into());
        }
        if role == StreamRole::Acceptor {
            stream.write_all(&buf).await?;
        }
    }
    stream.shutdown().await?;
    if stream.read(&mut buf).await? != 0 {
        return Err("unexpected trailing echo data".into());
    }
    Ok(())
}

async fn grpc_client(stream: SendRecvStream, addr: SocketAddr) -> Result {
    let mut ssl = SslConnector::builder(SslMethod::tls_client())?;
    ssl.set_ca_file("cert.pem")?;
    ssl.set_alpn_protos(b"\x02h2")?;
    let stream = Arc::new(Mutex::new(Some(stream)));
    let connector = RdmaConnector::new(move |_| {
        std::future::ready(
            stream
                .lock()
                .unwrap()
                .take()
                .ok_or(rdma_io::Error::ConnectionFault("unexpected gRPC reconnect")),
        )
    });
    let tls = TlsConnector::new(connector, ssl.build(), "rdma-e2e".to_string());
    let channel = Endpoint::from_shared(format!("https://{addr}"))?
        .connect_with_connector(tls)
        .await?;
    let mut client = GreeterClient::new(channel);
    for seq in 1..=32 {
        let name = format!("RDMA-{seq}");
        let expected = format!("Hello {name}!");
        let reply = client.say_hello(HelloRequest { name }).await?.into_inner();
        if reply.message != expected {
            return Err(format!("incorrect gRPC response at request {seq}").into());
        }
    }
    Ok(())
}

async fn grpc_server(stream: SendRecvStream, connection: SendRecvDriver) -> Result {
    let mut ssl = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server())?;
    ssl.set_certificate_file("cert.pem", SslFiletype::PEM)?;
    ssl.set_private_key_file("key.pem", SslFiletype::PEM)?;
    ssl.check_private_key()?;
    ssl.set_alpn_protos(b"\x02h2")?;
    // Keep admission pending after one stream: ending it would cancel the TLS handshake.
    let mut stream = Some(stream);
    let incoming = RdmaIncoming::fail_fast(move || {
        let next = stream.take();
        async move {
            match next {
                Some(stream) => Ok(stream),
                None => std::future::pending().await,
            }
        }
    });
    let mut drained = None;
    Server::builder()
        .add_service(GreeterServer::new(MyGreeter))
        .serve_with_incoming_shutdown(TlsIncoming::new(incoming, ssl.build()), async {
            drained = Some(connection.await);
        })
        .await?;
    drained.ok_or("gRPC server exited before connection shutdown")??;
    Ok(())
}

async fn exercise(role: StreamRole, mode: &str, addr: SocketAddr) -> Result {
    let config = SendRecvConfig::for_depth(1)?;
    let ctx = resolve_context(&TokioReactor, addr).await?;
    let (handle, driver) = RdmaDriver::builder()
        .reactor(TokioReactor)
        .completion_mode(CompletionMode::SharedFdSized(config.queue_depths(role)?))
        .build(ctx)?;
    let progress = tokio::spawn(driver.run());
    let (stream, connection) = match role {
        StreamRole::Acceptor => {
            let listener = handle.listen(addr).await?;
            eprintln!("listening {mode} {addr}");
            SendRecvStream::accept(&listener, config).await?
        }
        StreamRole::Connector => SendRecvStream::connect(&handle, addr, config).await?,
    };
    if mode == "grpc" && role == StreamRole::Acceptor {
        grpc_server(stream, connection).await?;
    } else {
        let work = async {
            if mode == "grpc" {
                grpc_client(stream, addr).await
            } else {
                echo(stream, role).await
            }
        };
        tokio::try_join!(work, async { Ok(connection.await?) })?;
    }
    handle.shutdown();
    progress.await??;
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [side, mode, addr] = args.as_slice() else {
        return Err("usage: rdma-e2e server|client echo|grpc IP:PORT".into());
    };
    let role = match side.as_str() {
        "server" => StreamRole::Acceptor,
        "client" => StreamRole::Connector,
        _ => return Err("expected server or client".into()),
    };
    if !matches!(mode.as_str(), "grpc" | "echo") {
        return Err("expected grpc or echo".into());
    }
    tokio::time::timeout(Duration::from_secs(40), exercise(role, mode, addr.parse()?)).await??;
    println!("passed {side} {mode}");
    Ok(())
}
