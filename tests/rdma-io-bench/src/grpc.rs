//! Tonic gRPC over HTTP/2 on v3 RDMA streams (`rh2`) or kernel sockets (`tcp`).

use std::future::Future;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use futures_util::TryStreamExt;
use tokio::task::JoinSet;
use tonic::transport::{Endpoint, Server};
use tonic::{Request, Response, Status};

use crate::common::{ClientOpts, ServerOpts, connect_with_retry};
use crate::greeter::greeter_client::GreeterClient;
use crate::greeter::greeter_server::{Greeter, GreeterServer};
use crate::greeter::{HelloReply, HelloRequest};
use crate::metrics::{BenchMetrics, spawn_resource_sampler};
use crate::report::BenchResult;
use crate::tls_common;

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

/// RDMA HTTP/2 gRPC client (`--mode rh2`): tonic-tls + OpenSSL over the RDMA
/// byte stream.
pub(crate) async fn run_stream_client(
    transport: impl tonic_tls::Transport,
    opts: &ClientOpts,
    transport_label: &str,
    protocols: &crate::streams::Protocols,
) -> Result<BenchResult, Box<dyn std::error::Error>> {
    let uri = format!("https://{}", opts.connect);
    let ssl_connector = tls_common::build_connector(&opts.cert);

    let mut clients = Vec::with_capacity(opts.connections);
    for _ in 0..opts.connections {
        let connector = tonic_tls::openssl::TlsConnector::new(
            transport.clone(),
            ssl_connector.clone(),
            "rdma-bench".to_string(),
        );
        let channel = Endpoint::from_shared(uri.clone())?
            .connect_with_connector(connector)
            .await?;
        clients.push(GreeterClient::new(channel));
    }

    eprintln!(
        "Connected {} clients to {} (mode=rh2, transport={}, threads={})",
        opts.connections, uri, transport_label, opts.threads
    );

    protocols.measuring(opts)?;
    run_channel_clients(opts, clients, "rh2", transport_label).await
}

/// TCP baseline gRPC client (`--mode tcp`): tonic-tls + OpenSSL over a standard
/// TCP socket (no RDMA).
///
/// Uses the same TLS/gRPC stack as `rh2` so the only variable is the underlying
/// byte transport (kernel TCP vs RDMA).
pub async fn run_tcp_client(opts: &ClientOpts) -> Result<(), Box<dyn std::error::Error>> {
    let uri = format!("https://{}:{}", opts.connect.ip(), opts.connect.port());
    let ssl_connector = tls_common::build_connector(&opts.cert);

    // Create connections over plain TCP (retry for parity; TCP rarely needs it).
    let mut clients = Vec::with_capacity(opts.connections);
    for i in 0..opts.connections {
        let channel = connect_with_retry(&format!("tcp conn {i}"), Duration::from_secs(15), || {
            let ssl_connector = ssl_connector.clone();
            let uri = uri.clone();
            async move {
                let endpoint = Endpoint::from_shared(uri)?;
                let transport = tonic_tls::TcpTransport::from_endpoint(&endpoint);
                let connector = tonic_tls::openssl::TlsConnector::new(
                    transport,
                    ssl_connector,
                    "rdma-bench".to_string(),
                );
                endpoint
                    .connect_with_connector(connector)
                    .await
                    .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)
            }
        })
        .await?;
        clients.push(GreeterClient::new(channel));
    }

    eprintln!(
        "Connected {} clients to {} (mode=tcp, threads={})",
        opts.connections, uri, opts.threads
    );

    run_channel_clients(opts, clients, "tcp", "tcp")
        .await?
        .print(&opts.report);
    Ok(())
}

/// Shared warmup + benchmark + report loop for any tonic `Channel`-based client
/// (RDMA-tls or TCP). The connection setup differs; everything after is common.
async fn run_channel_clients(
    opts: &ClientOpts,
    clients: Vec<GreeterClient<tonic::transport::Channel>>,
    mode: &str,
    transport: &str,
) -> Result<BenchResult, Box<dyn std::error::Error>> {
    let payload = "x".repeat(opts.payload);

    // Concurrent in-flight RPCs per connection. Each is an independent request
    // loop sharing the connection's `Channel` (cheaply cloneable); h2 multiplexes
    // them as concurrent streams over the one RDMA connection, so a depth > 1
    // keeps several requests — and therefore several transport sends — pipelined
    // instead of the strict one-at-a-time ping-pong.
    //
    // send-recv and credit-ring pipeline safely at depth > 1.
    //
    // read-ring also pipelines at depth > 1 now. Its former `in_flight = 1` cap
    // guarded a *bidirectional* flow-control deadlock (both peers write-block
    // with spent doorbells, neither reads, so their Write+Imm RNR-stall with no
    // wakeup source). That is fixed by the doorbell-blocked RDMA-Read *heartbeat*
    // in `read_ring_transport::send_gather`: a doorbell-blocked sender posts a
    // one-sided Read whose completion re-polls the write path and pumps the
    // stream's recv-drain / doorbell-repost cascade, so a symmetric write-block
    // self-unwinds instead of wedging. Validated cross-VM on MANA RoCEv2 with a
    // reboot-clean A/B (`conn=4 in_flight=8 payload=256`: 5/5 pass with the
    // heartbeat vs 3/3 warmup-wedge without) and a boundary sweep up to
    // `conn=16 in_flight=64 payload=1024` — 0 deadlocks.
    //
    // NOTE (perf, not correctness): read-ring at deep pipelines with larger
    // payloads (e.g. `conn=8 in_flight=32 payload=1024`) collapses to a
    // low-throughput byte-ring-saturation regime (RDMA-Read head-refresh RTT
    // bubbles); prefer send-recv/credit-ring for large-payload pipelines.
    // See docs/archive/v1/bugs/read-ring-concurrent-stream-deadlock.md.
    let depth = opts.in_flight.max(1);
    let fail_fast = mode == "rh2";

    // Client CPU + peak-RSS sampling window is [warmup_deadline, bench_deadline],
    // so the reported CPU-per-op excludes connection setup and warmup (mirrors
    // `--mode echo`). Both deadlines are computed up front and shared with the
    // warmup/benchmark loops below.
    let warmup_deadline = Instant::now() + Duration::from_secs(opts.warmup);
    let bench_deadline = warmup_deadline + Duration::from_secs(opts.duration);
    let sampler = spawn_resource_sampler(warmup_deadline, bench_deadline);

    // Warmup
    if opts.warmup > 0 {
        eprintln!("Warming up for {}s...", opts.warmup);
        let mut warmup_handles = JoinSet::new();
        for client in clients.clone() {
            for _ in 0..depth {
                let mut client = client.clone();
                let p = payload.clone();
                let deadline = warmup_deadline;
                warmup_handles.spawn(async move {
                    while Instant::now() < deadline {
                        let result = client.say_hello(HelloRequest { name: p.clone() }).await;
                        if fail_fast {
                            result?;
                        }
                    }
                    Ok::<_, Status>(())
                });
            }
        }
        while let Some(done) = warmup_handles.join_next().await {
            done??;
        }
        eprintln!("Warmup complete");
    }

    // Benchmark. One histogram slot per concurrent request loop so the loops
    // never contend on the same lock.
    let metrics = BenchMetrics::new(opts.connections * depth);

    eprintln!(
        "Benchmarking for {}s ({depth} concurrent RPC(s) per connection)...",
        opts.duration
    );

    let mut handles = JoinSet::new();
    for (conn_id, client) in clients.into_iter().enumerate() {
        for sub in 0..depth {
            let slot = conn_id * depth + sub;
            let mut client = client.clone();
            let m = metrics.clone();
            let p = payload.clone();
            let deadline = bench_deadline;
            handles.spawn(async move {
                while Instant::now() < deadline {
                    let start = Instant::now();
                    match client.say_hello(HelloRequest { name: p.clone() }).await {
                        Ok(_) => {
                            m.record(slot, start.elapsed()).await;
                        }
                        Err(e) if fail_fast => return Err(e),
                        Err(e) => {
                            tracing::trace!(conn_id, error = %e, "RPC failed");
                            m.record_error();
                        }
                    }
                }
                Ok(())
            });
        }
    }

    while let Some(done) = handles.join_next().await {
        done??;
    }

    // Report
    let (cpu_seconds, peak_rss_kb) = sampler.await?;
    let hist = metrics.merged_histogram().await;
    let result = BenchResult::from_histogram(
        &hist,
        mode,
        transport,
        opts.connections,
        opts.threads,
        depth,
        opts.duration,
        opts.payload,
        metrics.total_errors.load(Ordering::Relaxed),
    )
    .with_resource_usage(cpu_seconds, peak_rss_kb);

    Ok(result)
}

// ---------------------------------------------------------------------------
// Server
// ---------------------------------------------------------------------------

struct BenchGreeter;

#[tonic::async_trait]
impl Greeter for BenchGreeter {
    async fn say_hello(
        &self,
        request: Request<HelloRequest>,
    ) -> Result<Response<HelloReply>, Status> {
        let name = request.into_inner().name;
        Ok(Response::new(HelloReply {
            message: format!("Hello {name}"),
        }))
    }
}

/// RDMA HTTP/2 gRPC server (`--mode rh2`).
pub(crate) async fn run_stream_server<I>(
    incoming: I,
    opts: &ServerOpts,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Box<dyn std::error::Error>>
where
    I: tonic_tls::Incoming,
    I::Io: tonic::transport::server::Connected,
{
    let acceptor = tls_common::build_acceptor(&opts.cert, &opts.key);
    serve_incoming(
        tonic_tls::openssl::TlsIncoming::new(incoming, acceptor),
        shutdown,
    )
    .await
}

async fn serve_incoming<IO, E>(
    incoming: impl futures_util::Stream<Item = Result<IO, E>>,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Box<dyn std::error::Error>>
where
    IO: tokio::io::AsyncRead
        + tokio::io::AsyncWrite
        + tonic::transport::server::Connected
        + Unpin
        + Send
        + 'static,
    E: Into<Box<dyn std::error::Error + Send + Sync>> + std::fmt::Display,
{
    // Tonic logs accept errors and can wait indefinitely for active RPCs
    // after EOF. Report the error even if its server future never returns.
    let mut accept_error = None;
    let failed = tokio::sync::Notify::new();
    let incoming = incoming.inspect_err(|e| {
        accept_error = Some(format!("rh2 accept failed: {e}"));
        failed.notify_one();
    });
    let server = Server::builder()
        .add_service(GreeterServer::new(BenchGreeter))
        .serve_with_incoming_shutdown(incoming, shutdown);
    tokio::select! {
        result = server => result?,
        _ = failed.notified() => {}
    }

    if let Some(error) = accept_error {
        return Err(error.into());
    }
    Ok(())
}

#[tokio::test]
async fn terminal_accept_failure_interrupts_active_connection_drain() {
    use futures_util::{StreamExt, stream};
    use tokio::io::AsyncReadExt;

    // Leave HTTP/2's initial SETTINGS write blocked while the listener fails.
    let (mut client, server) = tokio::io::duplex(1);
    let incoming = stream::iter([Ok(server)]).chain(stream::once(async {
        client.read_exact(&mut [0]).await.unwrap();
        Err(std::io::Error::other("terminal accept failure"))
    }));
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        serve_incoming(incoming, std::future::pending()),
    )
    .await
    .expect("tonic waited for the held connection");
    assert_eq!(
        result.unwrap_err().to_string(),
        "rh2 accept failed: terminal accept failure"
    );
}

/// TCP baseline gRPC server (`--mode tcp`): same TLS/gRPC stack as `rh2` over a
/// kernel TCP listener so the only variable is the underlying byte transport.
pub async fn run_tcp_server(
    opts: &ServerOpts,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Box<dyn std::error::Error>> {
    let acceptor = tls_common::build_acceptor(&opts.cert, &opts.key);

    // Disable Nagle to match the echo/rh1 TCP paths (fair low-latency baseline).
    let tcp_incoming =
        tonic::transport::server::TcpIncoming::bind(opts.bind)?.with_nodelay(Some(true));
    let tls_incoming = tonic_tls::openssl::TlsIncoming::new(tcp_incoming, acceptor);

    eprintln!("Benchmark server listening on {} (mode=tcp)", opts.bind);

    Server::builder()
        .add_service(GreeterServer::new(BenchGreeter))
        .serve_with_incoming_shutdown(tls_incoming, shutdown)
        .await?;

    Ok(())
}
