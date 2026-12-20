use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use rdma_io_bench::common::ClientOpts;
use rdma_io_bench::streams::{self, ApiVersion, FdMode};
use rdma_io_bench::{echo, grpc, h1};

#[derive(Parser)]
#[command(name = "rdma-bench-client", about = "RDMA gRPC benchmark client")]
struct Args {
    #[arg(long, default_value = "127.0.0.1:50051")]
    connect: SocketAddr,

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

    /// Tokio worker threads (0 = runtime default). Match both peers for
    /// CPU comparisons. Offered load is --connections times --in-flight.
    #[arg(long, default_value_t = 2)]
    threads: usize,

    #[arg(long, default_value_t = 2)]
    connections: usize,

    /// Pipeline depth per echo connection or concurrent RPCs per HTTP/2 connection.
    #[arg(long, default_value_t = 1)]
    in_flight: usize,

    /// Maximum bytes per ring WRITE. Larger stream writes are fragmented.
    #[arg(long, default_value_t = 1500)]
    ring_max_msg: usize,

    /// Read-ring pipeline or credit-ring window (0 = automatic). Match both peers.
    #[arg(long, visible_alias = "ring-max-inflight", default_value_t = 0)]
    ring_queue_depth: usize,

    /// Number of connection retries for the raw TCP echo baseline.
    #[arg(long, default_value_t = 5)]
    connect_retries: u32,

    #[arg(long, default_value_t = 10)]
    duration: u64,

    #[arg(long, default_value_t = 5)]
    warmup: u64,

    /// Payload bytes. For SEND/RECV stream-echo, match the server's --payload.
    #[arg(long, default_value_t = 64)]
    payload: usize,

    /// Open-loop target request rate (req/s) for echo or HTTP/1.1. When
    /// set, the client issues at this fixed rate (split evenly across
    /// `--connections`) instead of running closed-loop at saturation, and
    /// latency is measured from each request's scheduled time. Omit for the
    /// default closed-loop behavior. `--in-flight` still sizes the transport
    /// queues, so set it high enough to hold `target_rps × latency` outstanding.
    #[arg(long)]
    target_rps: Option<u64>,

    #[arg(long, default_value = "build/certs/cert.pem")]
    cert: PathBuf,

    #[arg(long, default_value = "build/certs/key.pem")]
    key: PathBuf,

    #[arg(long, default_value = "text")]
    report: String,
}

impl Args {
    /// Build the shared client run parameters passed to the per-protocol
    /// runners (`grpc`, `h1`).
    fn client_opts(&self) -> ClientOpts {
        ClientOpts {
            completion_mode: self.completion_mode.unwrap_or_default(),
            connect: self.connect,
            connections: self.connections,
            threads: self.threads,
            in_flight: self.in_flight,
            warmup: self.warmup,
            duration: self.duration,
            payload: self.payload,
            target_rps: self.target_rps,
            cert: self.cert.clone(),
            key: self.key.clone(),
            report: self.report.clone(),
        }
    }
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

    // `--target-rps` (open-loop) is only meaningful for the echo and HTTP/1.1
    // clients; the gRPC (`rh2`/`tcp`) runners ignore it. Reject misuse
    // up front rather than silently running closed-loop or emitting a
    // zero-request result.
    if let Some(rps) = args.target_rps {
        const OPEN_LOOP_MODES: &[&str] = &["echo", "stream-echo", "rh1", "tcp1"];
        if rps == 0 {
            eprintln!("--target-rps must be greater than 0");
            std::process::exit(1);
        }
        if !OPEN_LOOP_MODES.contains(&args.mode.as_str()) {
            eprintln!(
                "--target-rps is only supported for echo / stream-echo / rh1 / tcp1 modes; \
                 got --mode {} (gRPC paces itself internally)",
                args.mode
            );
            std::process::exit(1);
        }
    }

    let mut builder = tokio::runtime::Builder::new_multi_thread();
    builder.enable_all();
    // `--threads 0` = tokio's default (one worker per core); otherwise cap.
    if args.threads > 0 {
        builder.worker_threads(args.threads);
    }
    let rt = builder.build()?;

    rt.block_on(run(args))
}

async fn run(args: Args) -> Result<(), Box<dyn std::error::Error>> {
    let opts = args.client_opts();
    if matches!(args.mode.as_str(), "rh1" | "rh2" | "stream-echo") {
        return streams::v3_client(
            &opts,
            &args.mode,
            &args.transport,
            args.ring_max_msg,
            args.ring_queue_depth,
        )
        .await;
    }

    match args.mode.as_str() {
        "tcp" => grpc::run_tcp_client(&opts).await,
        "tcp1" => h1::run_tcp1_client(&opts).await,
        "echo" => {
            echo::run_tcp_echo_client(
                args.connect,
                args.connections,
                args.connect_retries,
                args.in_flight,
                args.payload,
                args.warmup,
                args.duration,
                args.threads,
                args.target_rps,
                &args.report,
            )
            .await
        }
        other => {
            eprintln!("Unknown mode: {other}. Supported: rh2, tcp, rh1, tcp1, echo, stream-echo");
            std::process::exit(1);
        }
    }
}
