use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use rdma_io::credit_ring_transport::CreditRingConfig;
use rdma_io::read_ring_transport::ReadRingConfig;
use rdma_io::send_recv_transport::SendRecvConfig;
use rdma_io::transport::TransportBuilder;
use rdma_io::transport_common::MemoryWindowMode;
use rdma_io::wr::QpType;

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
    #[arg(long, value_enum, default_value = "v1")]
    api_version: ApiVersion,

    /// V3 completion queues: per connection (fd, default) or per driver (shared-fd).
    #[arg(long, value_enum)]
    completion_mode: Option<FdMode>,

    /// RDMA transport: send-recv, read-ring, or credit-ring.
    /// Works with both rh2 and rh3 modes.
    #[arg(long, default_value = "send-recv")]
    transport: String,

    /// Force Type-2 Memory Windows for the ring transports instead of the
    /// default auto-detect. By default the transport binds a Memory Window
    /// when the NIC supports one and falls back to the MR rkey automatically on
    /// NICs that report max_mw=0 (e.g. Azure MANA). Pass this to fail fast
    /// instead (useful on MW-capable NICs / in CI).
    #[arg(long, default_value_t = false)]
    require_mw: bool,

    /// Tokio worker threads (0 = runtime default). Match both peers for
    /// CPU comparisons. Offered load is --connections times --in-flight.
    #[arg(long, default_value_t = 2)]
    threads: usize,

    #[arg(long, default_value_t = 2)]
    connections: usize,

    /// Requests kept outstanding per connection. In `echo` mode this is the
    /// transport-level pipeline depth; in the gRPC modes (`rh2`/`rh3`/`tcp`) it
    /// is the number of concurrent in-flight RPCs issued per connection (h2/h3
    /// multiplex them over the one connection).
    #[arg(long, default_value_t = 1)]
    in_flight: usize,

    /// Ring transport `max_message_size` in bytes (ring transports; `echo` and
    /// `rh2`): the largest payload carried in a single RDMA message. In `echo`
    /// mode a larger payload is truncated to this; in `rh2` (gRPC byte stream) a
    /// larger write is fragmented into `ceil(len / max_message_size)` messages,
    /// so raising it avoids fragmenting large gRPC payloads (e.g. set 8192 for an
    /// 8 KiB payload to send one message instead of ~6). This no longer bounds
    /// the in-flight budget — that is auto-derived from --in-flight (see
    /// --ring-queue-depth). Must match the server.
    #[arg(long, default_value_t = 1500)]
    ring_max_msg: usize,

    /// Advanced override for the ring transport's in-flight budget (ring
    /// transports; `echo` and `rh2`): sizes the send/doorbell/CQ queues for this
    /// many outstanding
    /// messages. 0 (default) auto-derives the budget from --in-flight with
    /// headroom, so the ring always has at least as many slots as the client
    /// keeps in flight — this prevents the silent RNR over-subscription
    /// collapse that happens when a deep --in-flight falls back to the small
    /// ring_capacity/ring_max_msg default. Set >0 only to force a specific
    /// depth (e.g. to reproduce that collapse). Must match the server. Also
    /// accepted as --ring-max-inflight.
    #[arg(long, visible_alias = "ring-max-inflight", default_value_t = 0)]
    ring_queue_depth: usize,

    /// Number of times to retry a failed connection setup (echo mode only)
    /// before giving up, with a short linear backoff. Absorbs the MANA RoCEv2
    /// preview's intermittent CM "Unreachable"/"Rejected" failures at high
    /// connection counts so one flaky connect doesn't abort the whole run.
    #[arg(long, default_value_t = 5)]
    connect_retries: u32,

    #[arg(long, default_value_t = 10)]
    duration: u64,

    #[arg(long, default_value_t = 5)]
    warmup: u64,

    #[arg(long, default_value_t = 64)]
    payload: usize,

    /// Open-loop target request rate (req/s) for `echo` / `rh1` / `tcp1`. When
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
            api_version: self.api_version,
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

/// Map the `--require-mw` flag to a [`MemoryWindowMode`]. Default is `Auto`
/// (detect + fall back to the MR rkey); `--require-mw` forces Memory Windows.
fn mw_mode(require_mw: bool) -> MemoryWindowMode {
    if require_mw {
        MemoryWindowMode::Require
    } else {
        MemoryWindowMode::Auto
    }
}

/// Resolve the ring transport's `max_in_flight` (send/doorbell/CQ depth). An
/// explicit `--ring-queue-depth` (>0) wins; otherwise size the ring from the
/// application's `--in-flight` with headroom so the ring always has at least as
/// many outstanding-message slots as the client pipelines. This prevents the
/// silent RNR over-subscription collapse that occurs when a deep `--in-flight`
/// would otherwise fall back to the small `ring_capacity / ring_max_msg` default
/// (~43 slots). The transport clamps the result to the device's queue limits.
/// Both peers derive the same value from the same `--in-flight`, preserving the
/// required client/server symmetry.
fn ring_max_in_flight(ring_queue_depth: usize, in_flight: usize) -> Option<usize> {
    if ring_queue_depth > 0 {
        Some(ring_queue_depth)
    } else {
        Some((in_flight.max(1) * 2).max(16))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let args = Args::parse();
    args.api_version.validate(
        &args.mode,
        &args.transport,
        args.require_mw,
        args.ring_max_msg,
        args.ring_queue_depth,
        args.completion_mode,
    )?;

    // `--target-rps` (open-loop) is only meaningful for the echo and HTTP/1.1
    // clients; the gRPC (`rh2`/`rh3`/`tcp`) runners ignore it. Reject misuse
    // up front rather than silently running closed-loop or emitting a
    // zero-request result.
    if let Some(rps) = args.target_rps {
        const OPEN_LOOP_MODES: &[&str] = &["echo", "rh1", "tcp1"];
        if rps == 0 {
            eprintln!("--target-rps must be greater than 0");
            std::process::exit(1);
        }
        if !OPEN_LOOP_MODES.contains(&args.mode.as_str()) {
            eprintln!(
                "--target-rps (open-loop) is only supported for echo / rh1 / tcp1 modes; \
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
    if args.api_version == ApiVersion::V3 {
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
        "stream-echo" => {
            use rdma_io_tonic::tls::RdmaTransport;
            match args.transport.as_str() {
                "send-recv" => {
                    echo::run_stream_client(
                        RdmaTransport::new(SendRecvConfig::stream_with_depth(args.in_flight)),
                        &opts,
                        &args.transport,
                    )
                    .await
                }
                "read-ring" => {
                    echo::run_stream_client(
                        RdmaTransport::new(ring_config_read(&args)),
                        &opts,
                        &args.transport,
                    )
                    .await
                }
                "credit-ring" => {
                    echo::run_stream_client(
                        RdmaTransport::new(ring_config_credit(&args)),
                        &opts,
                        &args.transport,
                    )
                    .await
                }
                _ => return Err("stream-echo requires an RDMA stream transport".into()),
            }?
            .print(&opts.report);
            Ok(())
        }
        "rh2" => dispatch_rh2(&args, &opts).await,
        "rh3" => dispatch_rh3(&args, &opts).await,
        "tcp" => grpc::run_tcp_client(&opts).await,
        "rh1" => dispatch_rh1(&args, &opts).await,
        "tcp1" => h1::run_tcp1_client(&opts).await,
        "echo" => run_echo_bench(&args).await,
        other => {
            eprintln!(
                "Unknown mode: {other}. Supported: rh2, rh3, tcp, rh1, tcp1, echo, stream-echo"
            );
            std::process::exit(1);
        }
    }
}

/// Build the selected RDMA transport for `rh2` and drive the gRPC client.
async fn dispatch_rh2(args: &Args, opts: &ClientOpts) -> Result<(), Box<dyn std::error::Error>> {
    match args.transport.as_str() {
        "send-recv" => {
            grpc::run_rh2_client(
                SendRecvConfig::stream_with_depth(args.in_flight),
                opts,
                &args.transport,
            )
            .await
        }
        "read-ring" => grpc::run_rh2_client(ring_config_read(args), opts, &args.transport).await,
        "credit-ring" => {
            grpc::run_rh2_client(ring_config_credit(args), opts, &args.transport).await
        }
        other => {
            eprintln!("Unknown transport: {other}. Supported: send-recv, read-ring, credit-ring");
            std::process::exit(1);
        }
    }
}

/// Build the selected RDMA transport for `rh1` and drive the HTTP/1.1 client.
async fn dispatch_rh1(args: &Args, opts: &ClientOpts) -> Result<(), Box<dyn std::error::Error>> {
    match args.transport.as_str() {
        "send-recv" => {
            h1::run_h1_client(
                SendRecvConfig::stream_with_depth(args.in_flight),
                opts,
                &args.transport,
            )
            .await
        }
        "read-ring" => h1::run_h1_client(ring_config_read(args), opts, &args.transport).await,
        "credit-ring" => h1::run_h1_client(ring_config_credit(args), opts, &args.transport).await,
        other => {
            eprintln!("Unknown transport: {other}. Supported: send-recv, read-ring, credit-ring");
            std::process::exit(1);
        }
    }
}

/// Build the selected RDMA transport for `rh3` and drive the HTTP/3 client.
async fn dispatch_rh3(args: &Args, opts: &ClientOpts) -> Result<(), Box<dyn std::error::Error>> {
    match args.transport.as_str() {
        "send-recv" => grpc::run_h3_client(SendRecvConfig::datagram(), opts, &args.transport).await,
        "read-ring" => {
            grpc::run_h3_client(
                ReadRingConfig::datagram().with_memory_window_mode(mw_mode(args.require_mw)),
                opts,
                &args.transport,
            )
            .await
        }
        "credit-ring" => {
            grpc::run_h3_client(
                CreditRingConfig::datagram().with_memory_window_mode(mw_mode(args.require_mw)),
                opts,
                &args.transport,
            )
            .await
        }
        other => {
            eprintln!("Unknown transport: {other}. Supported: send-recv, read-ring, credit-ring");
            std::process::exit(1);
        }
    }
}

/// Read-ring stream config for the gRPC/HTTP modes: sizes `max_message_size`
/// and the in-flight budget from `--ring-max-msg` / `--in-flight`.
fn ring_config_read(args: &Args) -> ReadRingConfig {
    let mut config = ReadRingConfig::datagram().with_memory_window_mode(mw_mode(args.require_mw));
    config.max_message_size = args.ring_max_msg;
    config.max_in_flight = ring_max_in_flight(args.ring_queue_depth, args.in_flight);
    config
}

/// Credit-ring stream config for the gRPC/HTTP modes (see [`ring_config_read`]).
fn ring_config_credit(args: &Args) -> CreditRingConfig {
    let mut config = CreditRingConfig::datagram().with_memory_window_mode(mw_mode(args.require_mw));
    config.max_message_size = args.ring_max_msg;
    config.max_in_flight = ring_max_in_flight(args.ring_queue_depth, args.in_flight);
    config
}

/// Direct transport-level echo benchmark (no tonic/TLS/gRPC). `--transport tcp`
/// selects the raw-TCP baseline; the others drive the raw RDMA transport.
async fn run_echo_bench(args: &Args) -> Result<(), Box<dyn std::error::Error>> {
    match args.transport.as_str() {
        "tcp" => {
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
        "send-recv" => {
            let config = SendRecvConfig {
                buf_size: args.payload.max(64),
                num_recv_bufs: args.in_flight + 2,
                num_send_bufs: args.in_flight + 2,
                max_inline_data: 0,
                qp_type: QpType::Rc,
            };
            run_echo_bench_with(args, config, "send-recv").await
        }
        "read-ring" => {
            warn_ring_payload(args.payload, args.ring_max_msg);
            let mut config =
                ReadRingConfig::datagram().with_memory_window_mode(mw_mode(args.require_mw));
            config.max_message_size = args.ring_max_msg;
            config.max_in_flight = ring_max_in_flight(args.ring_queue_depth, args.in_flight);
            run_echo_bench_with(args, config, "read-ring").await
        }
        "credit-ring" => {
            warn_ring_payload(args.payload, args.ring_max_msg);
            let mut config =
                CreditRingConfig::datagram().with_memory_window_mode(mw_mode(args.require_mw));
            config.max_message_size = args.ring_max_msg;
            config.max_in_flight = ring_max_in_flight(args.ring_queue_depth, args.in_flight);
            run_echo_bench_with(args, config, "credit-ring").await
        }
        other => {
            eprintln!(
                "Unknown transport: {other}. Supported: send-recv, read-ring, credit-ring, tcp"
            );
            std::process::exit(1);
        }
    }
}

/// The ring transports carry one message per RDMA-Write, capped at
/// `ring_max_msg` bytes, so larger echo payloads are truncated to one message.
fn warn_ring_payload(payload: usize, ring_max_msg: usize) {
    if payload > ring_max_msg {
        eprintln!(
            "warning: echo payload {payload} > ring max_message_size {ring_max_msg}; \
             the ring transports will truncate each message to {ring_max_msg} bytes"
        );
    }
}

async fn run_echo_bench_with<B>(
    args: &Args,
    builder: B,
    transport_label: &str,
) -> Result<(), Box<dyn std::error::Error>>
where
    B: TransportBuilder,
{
    echo::run_transport_echo_client(
        builder,
        args.connect,
        args.connections,
        args.connect_retries,
        args.in_flight,
        args.payload,
        args.warmup,
        args.duration,
        args.threads,
        transport_label,
        args.target_rps,
        &args.report,
    )
    .await
}
