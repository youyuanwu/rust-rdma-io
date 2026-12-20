use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use rdma_io_bench::common::ServerOpts;
use rdma_io_bench::streams::{self, ApiVersion, FdMode};
use rdma_io_bench::{echo, grpc, h1};

#[derive(Parser)]
#[command(name = "rdma-bench-server", about = "RDMA gRPC benchmark server")]
struct Args {
    #[arg(long, default_value = "0.0.0.0:50051")]
    bind: SocketAddr,

    #[arg(long, default_value = "rh2")]
    mode: String,

    /// RDMA byte-stream implementation (rh1, rh2 and stream-echo).
    #[arg(long, value_enum)]
    api_version: Option<ApiVersion>,

    /// V3 completion queues: per connection (fd, default) or per driver (shared-fd).
    #[arg(long, value_enum)]
    completion_mode: Option<FdMode>,

    /// RDMA transport: send-recv, read-ring, or credit-ring.
    #[arg(long, default_value = "send-recv")]
    transport: String,

    /// Per-connection send/recv pipeline depth. In the gRPC modes this sizes
    /// the send-recv stream's QP buffers so up to this many sends can be
    /// outstanding. In echo mode with a ring transport it drives the
    /// auto-derived ring in-flight budget (see --ring-queue-depth). Either way
    /// it must match the client's `--in-flight` so both peers size symmetrically.
    #[arg(long, default_value_t = 1)]
    in_flight: usize,

    /// Number of connections for sizing v3 shared-fd queues. Match the client.
    #[arg(long, default_value_t = 2)]
    connections: usize,

    /// SEND/RECV stream-echo payload size in bytes. Match the client.
    #[arg(long, default_value_t = 64)]
    payload: usize,

    /// Tokio worker threads (0 = runtime default). Match the client for CPU comparisons.
    #[arg(long, default_value_t = 0)]
    threads: usize,

    /// Maximum bytes per ring WRITE. Larger stream writes are fragmented.
    #[arg(long, default_value_t = 1500)]
    ring_max_msg: usize,

    /// Read-ring pipeline or credit-ring window (0 = automatic). Match both peers.
    #[arg(long, visible_alias = "ring-max-inflight", default_value_t = 0)]
    ring_queue_depth: usize,

    #[arg(long, default_value = "build/certs/cert.pem")]
    cert: PathBuf,

    #[arg(long, default_value = "build/certs/key.pem")]
    key: PathBuf,
}

impl Args {
    /// Build the shared server run parameters passed to the per-protocol
    /// runners (`grpc`, `h1`).
    fn server_opts(&self) -> ServerOpts {
        ServerOpts {
            bind: self.bind,
            connections: self.connections,
            payload: self.payload,
            completion_mode: self.completion_mode.unwrap_or_default(),
            cert: self.cert.clone(),
            key: self.key.clone(),
        }
    }
}

/// Resolve when the process receives SIGTERM (default `kill`) or SIGINT
/// (Ctrl-C). Used to drive graceful server shutdown so RDMA queue pairs are
/// torn down cleanly (via `rdma_disconnect`) instead of being abandoned on an
/// abrupt process kill — abrupt teardown wedges the Azure MANA connection
/// manager and makes back-to-back benchmark runs fail.
async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).expect("install SIGTERM handler");
    let mut int = signal(SignalKind::interrupt()).expect("install SIGINT handler");
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
    eprintln!("shutdown signal received; draining connections");
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let args = Args::parse();
    ApiVersion::validate(
        args.api_version,
        &args.mode,
        &args.transport,
        args.ring_max_msg,
        args.ring_queue_depth,
        args.completion_mode,
    )?;

    let mut builder = tokio::runtime::Builder::new_multi_thread();
    builder.enable_all();
    // `--threads 0` = tokio's default (one worker per core, the historical
    // server behaviour); otherwise cap the worker pool.
    if args.threads > 0 {
        builder.worker_threads(args.threads);
    }
    let rt = builder.build()?;
    rt.block_on(run(args))
}

async fn run(args: Args) -> Result<(), Box<dyn std::error::Error>> {
    let opts = args.server_opts();
    if matches!(args.mode.as_str(), "rh1" | "rh2" | "stream-echo") {
        return streams::v3_server(
            &opts,
            &args.mode,
            &args.transport,
            args.in_flight,
            args.ring_max_msg,
            args.ring_queue_depth,
            shutdown_signal(),
        )
        .await;
    }

    match args.mode.as_str() {
        "tcp" => grpc::run_tcp_server(&opts, shutdown_signal()).await,
        "tcp1" => h1::run_tcp1_server(&opts, shutdown_signal()).await,
        "echo" => echo::run_tcp_echo_server(args.bind, shutdown_signal()).await,
        other => {
            eprintln!("Unknown mode: {other}. Supported: rh2, tcp, rh1, tcp1, echo, stream-echo");
            std::process::exit(1);
        }
    }
}
