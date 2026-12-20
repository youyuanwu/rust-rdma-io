//! Shared stream server and FD-driven v3 adapters. Only setup is dynamic;
//! the workload runs on each concrete Tokio stream.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use rdma_io::v3::stream::{
    CreditRingConfig, CreditRingStream, ReadRingConfig, ReadRingStream, SendRecvConfig,
    SendRecvStream, StreamRole,
};
use rdma_io::v3::{CompletionMode, DriverHandle, QueueDepths, RdmaDriver, TokioReactor};
use rdma_io_tonic::{Handoff, RdmaConnector, RdmaIncoming, TokioRdmaStream};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tonic::transport::server::Connected;

use crate::common::{ClientOpts, ServerOpts};
use crate::{echo, grpc, h1};

type BenchResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FdMode {
    #[default]
    Fd,
    SharedFd,
}

pub fn validate(
    mode: &str,
    transport: &str,
    size: usize,
    queue: usize,
    completion: Option<FdMode>,
) -> BenchResult {
    if !matches!(mode, "rh1" | "rh2" | "stream-echo") {
        if mode == "echo" && transport != "tcp" {
            return Err("raw RDMA echo was retired; use --mode stream-echo".into());
        }
        if completion.is_some() {
            return Err("--completion-mode requires rh1, rh2 or stream-echo".into());
        }
        return Ok(());
    }
    if !matches!(transport, "send-recv" | "read-ring" | "credit-ring") {
        return Err("v3 streams require an RDMA transport".into());
    }
    if transport != "send-recv" && !(1..=65535).contains(&size) {
        return Err("v3 rings require --ring-max-msg in 1..=65535".into());
    }
    if transport == "read-ring" && queue != 0 && !(3..=i32::MAX as usize - 2).contains(&queue) {
        return Err("v3 read-ring requires --ring-queue-depth 0 or 3..=2147483645".into());
    }
    Ok(())
}

fn send_recv_config(mode: &str, depth: usize, payload: usize) -> rdma_io::Result<SendRecvConfig> {
    let mut config = SendRecvConfig::for_depth(depth)?;
    if mode == "stream-echo" {
        if payload == 0 {
            return Err(rdma_io::Error::InvalidArg(
                "empty stream-echo payload".into(),
            ));
        }
        // Echo writes at most one request at a time. Larger requests still
        // use the standard stream fragmentation limit.
        let size = payload.min(config.send.buffer_size);
        config.send.buffer_size = size;
        config.recv.buffer_size = size;
    }
    Ok(config)
}

fn read_pipeline(queue: usize, depth: usize) -> usize {
    if queue == 0 {
        (depth * 2).max(16)
    } else {
        queue
    }
}

fn read_config(size: usize, queue: usize, depth: usize) -> ReadRingConfig {
    let pipeline = read_pipeline(queue, depth);
    ReadRingConfig {
        max_message_size: size,
        send_pipeline: pipeline,
        recv_pipeline: pipeline,
        ..Default::default()
    }
}

fn credit_config(size: usize, queue: usize) -> rdma_io::Result<CreditRingConfig> {
    // Preserve the seven-record benchmark window independently of control headroom.
    let max = (QueueDepths::default().recv as usize - 1) / 2;
    let window = if queue == 0 { max } else { queue };
    if window > max {
        return Err(rdma_io::Error::InvalidArg(format!(
            "v3 credit-ring requires --ring-queue-depth <= {max}"
        )));
    }
    Ok(CreditRingConfig {
        max_message_size: size,
        send_window: window,
        recv_window: window,
        ..Default::default()
    })
}

impl FdMode {
    fn driver_mode(
        self,
        role: StreamRole,
        transport: &str,
        connections: usize,
        depth: usize,
        queue: usize,
    ) -> BenchResult<CompletionMode> {
        if self == Self::Fd {
            return Ok(CompletionMode::Fd);
        }
        if depth > i32::MAX as usize / 2 {
            return Err("--in-flight exceeds the CQ depth limit".into());
        }
        let (send, recv) = match transport {
            "send-recv" => {
                let slots = SendRecvConfig::for_depth(depth)?.queue_depths(role)?;
                (slots.send as usize, slots.recv as usize)
            }
            "read-ring" => {
                let pipeline = read_pipeline(queue, depth);
                (pipeline + 1, pipeline + 2)
            }
            "credit-ring" => {
                let qp = credit_config(1, queue)?.queue_depths()?;
                (qp.send as usize, qp.recv as usize)
            }
            _ => return Err(format!("unsupported v3 transport: {transport}").into()),
        };
        let budget = |slots: usize| {
            slots
                .checked_mul(connections)
                .filter(|&n| (1..=i32::MAX as usize).contains(&n))
                .map(|n| n as u32)
                .ok_or("shared-fd requires a total CQ depth in 1..=2147483647 per direction")
        };
        Ok(CompletionMode::SharedFd(QueueDepths {
            send: budget(send)?,
            recv: budget(recv)?,
        }))
    }
}

struct Protocols {
    failed: CancellationToken,
    tasks: Mutex<Option<JoinSet<rdma_io::Result<()>>>>,
}

impl Protocols {
    fn new() -> Self {
        Self {
            failed: CancellationToken::new(),
            tasks: Mutex::new(Some(JoinSet::new())),
        }
    }

    fn drive<S>(
        &self,
        (stream, progress): (
            S,
            impl Future<Output = rdma_io::Result<()>> + Send + 'static,
        ),
    ) -> rdma_io::Result<S> {
        let mut tasks = self.tasks.lock().unwrap();
        let tasks = tasks.as_mut().ok_or(rdma_io::Error::ConnectionFault(
            "benchmark stopped accepting ring tasks",
        ))?;
        // Tokio catches task panics. Cancel the workload on either panic or Err.
        let cancel = self.failed.clone().drop_guard();
        tasks.spawn(async move {
            progress.await?;
            cancel.disarm();
            Ok(())
        });
        Ok(stream)
    }

    async fn finish(&self) -> BenchResult {
        let mut tasks = self.tasks.lock().unwrap().take().unwrap();
        while let Some(done) = tasks.join_next().await {
            done??;
        }
        Ok(())
    }
}

async fn with_driver<T>(
    addr: SocketAddr,
    completion: CompletionMode,
    work: impl AsyncFnOnce(DriverHandle, Arc<Protocols>) -> BenchResult<T>,
) -> BenchResult<T> {
    let ctx = rdma_io::v3::resolve_context(&TokioReactor, addr).await?;
    let (handle, driver) = RdmaDriver::builder()
        .reactor(TokioReactor)
        .completion_mode(completion)
        .build(ctx)?;
    let protocols = Arc::new(Protocols::new());
    let mut progress = tokio::spawn(driver.run());
    let result = tokio::select! {
        result = work(handle.clone(), protocols.clone()) => result,
        _ = protocols.failed.cancelled() => Err("v3 ring progress failed".into()),
        stopped = &mut progress => {
            stopped??;
            return Err("v3 driver stopped during benchmark".into());
        }
    };
    let result = match result {
        Ok(value) => match tokio::time::timeout(Duration::from_secs(4), protocols.finish()).await {
            Ok(done) => done.map(|()| value),
            Err(_) => Err("v3 ring progress shutdown timed out".into()),
        },
        Err(error) => Err(error),
    };
    if result.is_err() {
        handle.abort();
    } else {
        handle.shutdown();
    }
    match tokio::time::timeout(Duration::from_secs(4), &mut progress).await {
        Ok(stopped) => stopped??,
        Err(_) => {
            handle.abort();
            progress.await??;
            return Err("v3 driver shutdown timed out".into());
        }
    }
    result
}

async fn client<S, Fut>(
    open: impl Fn(SocketAddr) -> Fut + Clone + Send + Sync + 'static,
    opts: &ClientOpts,
    mode: &str,
    transport: &str,
) -> BenchResult<crate::report::BenchResult>
where
    Fut: Future<Output = rdma_io::Result<S>> + Send,
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    TokioRdmaStream<S>: From<S>,
{
    let connector = RdmaConnector::new(move |addr| {
        let setup = open(addr);
        async move {
            tokio::time::timeout(Duration::from_secs(15), setup)
                .await
                .map_err(|_| rdma_io::Error::ConnectionFault("v3 stream setup timed out"))?
        }
    });
    match mode {
        "rh1" => h1::run_stream_client(connector, opts, transport).await,
        "rh2" => grpc::run_stream_client(connector, opts, transport).await,
        "stream-echo" => echo::run_stream_client(connector, opts, transport).await,
        _ => Err(format!("unsupported stream mode: {mode}").into()),
    }
}

pub async fn v3_client(
    opts: &ClientOpts,
    mode: &str,
    transport: &str,
    size: usize,
    queue: usize,
) -> BenchResult {
    let addr = opts.connect;
    let completion = opts.completion_mode.driver_mode(
        StreamRole::Connector,
        transport,
        opts.connections,
        opts.in_flight,
        queue,
    )?;
    let mut report = with_driver(
        addr,
        completion,
        async |handle, protocols| match transport {
            "send-recv" => {
                let config = send_recv_config(mode, opts.in_flight, opts.payload)?;
                let open = move |addr| {
                    let driver = handle.clone();
                    async move { SendRecvStream::connect(&driver, addr, config).await }
                };
                client(open, opts, mode, transport).await
            }
            "read-ring" => {
                let config = read_config(size, queue, opts.in_flight);
                let open = move |addr| {
                    let driver = handle.clone();
                    let protocols = protocols.clone();
                    async move {
                        protocols.drive(Handoff::<ReadRingStream>::new(
                            ReadRingStream::connect(&driver, addr, config).await?,
                        ))
                    }
                };
                client(open, opts, mode, transport).await
            }
            "credit-ring" => {
                let config = credit_config(size, queue)?;
                let open = move |addr| {
                    let driver = handle.clone();
                    let protocols = protocols.clone();
                    async move {
                        protocols.drive(Handoff::<CreditRingStream>::new(
                            CreditRingStream::connect(&driver, addr, config).await?,
                        ))
                    }
                };
                client(open, opts, mode, transport).await
            }
            _ => Err(format!("unsupported v3 transport: {transport}").into()),
        },
    )
    .await?;
    report.api_version = Some("v3");
    report.completion_mode = Some(opts.completion_mode);
    report.print(&opts.report);
    Ok(())
}

async fn serve<I>(
    incoming: I,
    opts: &ServerOpts,
    mode: &str,
    shutdown: impl Future<Output = ()>,
) -> BenchResult
where
    I: tonic_tls::Incoming<Error = std::io::Error> + Unpin,
    I::Io: Connected,
{
    match mode {
        "rh1" => h1::run_stream_server(incoming, opts, shutdown).await,
        "rh2" => grpc::run_stream_server(incoming, opts, shutdown).await,
        "stream-echo" => serve_connections(incoming, shutdown, echo::stream_echo_conn).await,
        _ => Err(format!("unsupported stream mode: {mode}").into()),
    }
}

pub(crate) async fn serve_connections<I, F>(
    mut incoming: I,
    shutdown: impl Future<Output = ()>,
    handler: impl Fn(I::Io) -> F,
) -> BenchResult
where
    I: tonic_tls::Incoming<Error = std::io::Error> + Unpin,
    F: Future<Output = ()> + Send + 'static,
{
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            _ = &mut shutdown => return Ok(()),
            conn = incoming.next() => {
                let stream = conn.ok_or("RDMA listener stopped")??;
                tokio::spawn(handler(stream));
            }
        }
    }
}

pub async fn v3_server(
    opts: &ServerOpts,
    mode: &str,
    transport: &str,
    depth: usize,
    size: usize,
    queue: usize,
    shutdown: impl Future<Output = ()>,
) -> BenchResult {
    let completion = opts.completion_mode.driver_mode(
        StreamRole::Acceptor,
        transport,
        opts.connections,
        depth,
        queue,
    )?;
    with_driver(opts.bind, completion, async |handle, protocols| {
        let listener = Arc::new(handle.listen(opts.bind).await?);
        eprintln!(
            "v3 server listening on {} ({mode}/{transport}, {completion:?})",
            listener.local_addr()
        );
        match transport {
            "send-recv" => {
                let config = send_recv_config(mode, depth, opts.payload)?;
                let streams = RdmaIncoming::fail_fast(move || {
                    let l = listener.clone();
                    async move { SendRecvStream::accept(&l, config).await }
                });
                serve(streams, opts, mode, shutdown).await
            }
            "read-ring" => {
                let config = read_config(size, queue, depth);
                let streams = RdmaIncoming::fail_fast(move || {
                    let l = listener.clone();
                    let protocols = protocols.clone();
                    async move {
                        protocols.drive(Handoff::<ReadRingStream>::new(
                            ReadRingStream::accept(&l, config).await?,
                        ))
                    }
                });
                serve(streams, opts, mode, shutdown).await
            }
            "credit-ring" => {
                let config = credit_config(size, queue)?;
                let streams = RdmaIncoming::fail_fast(move || {
                    let l = listener.clone();
                    let protocols = protocols.clone();
                    async move {
                        protocols.drive(Handoff::<CreditRingStream>::new(
                            CreditRingStream::accept(&l, config).await?,
                        ))
                    }
                });
                serve(streams, opts, mode, shutdown).await
            }
            _ => Err(format!("unsupported v3 transport: {transport}").into()),
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echo_pool_budget_scales_with_payload_without_changing_queue_depths() {
        let echo = send_recv_config("stream-echo", 512, 64).unwrap();
        let bytes = |pool: rdma_io::v3::PoolConfig| pool.buffer_count * pool.buffer_size;
        assert!((bytes(echo.send) + bytes(echo.recv)) * 256 < 25 * 1024 * 1024);
        let odd = send_recv_config("stream-echo", 4, 4093).unwrap();
        assert_eq!((odd.send.buffer_size, odd.recv.buffer_size), (4093, 4093));
        for (mode, payload) in [("rh1", 64), ("rh2", 64), ("stream-echo", 128 * 1024)] {
            let config = send_recv_config(mode, 512, payload).unwrap();
            assert_eq!(config.send.buffer_count, echo.send.buffer_count);
            assert_eq!(config.recv.buffer_count, echo.recv.buffer_count);
            assert_eq!(config.send.buffer_size, 64 * 1024);
            assert_eq!(config.recv.buffer_size, 64 * 1024);
        }
    }

    #[test]
    fn shared_fd_reserves_all_qp_slots() {
        for (role, transport, depth, queue, send, recv) in [
            (StreamRole::Connector, "send-recv", 1, 0, 8, 44),
            (StreamRole::Acceptor, "send-recv", 1, 0, 8, 40),
            (StreamRole::Connector, "send-recv", 8, 0, 36, 76),
            (StreamRole::Acceptor, "send-recv", 8, 0, 36, 72),
            (StreamRole::Connector, "read-ring", 1, 0, 68, 72),
            (StreamRole::Acceptor, "read-ring", 1, 7, 32, 36),
            (StreamRole::Connector, "credit-ring", 1, 0, 64, 68),
            (StreamRole::Acceptor, "credit-ring", 1, 2, 64, 28),
        ] {
            assert_eq!(
                FdMode::SharedFd
                    .driver_mode(role, transport, 4, depth, queue)
                    .unwrap(),
                CompletionMode::SharedFd(QueueDepths { send, recv })
            );
        }
    }

    #[test]
    fn reject_inapplicable_or_invalid_fd_budgets() {
        assert!(validate("echo", "tcp", 1500, 0, Some(FdMode::SharedFd)).is_err());
        for n in [0, i32::MAX as usize / 8 + 1, usize::MAX] {
            assert!(
                FdMode::SharedFd
                    .driver_mode(StreamRole::Connector, "send-recv", n, 1, 0)
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn protocol_panic_cancels_the_benchmark() {
        let protocols = Protocols::new();
        protocols
            .drive(((), async { panic!("test ring failure") }))
            .unwrap();
        tokio::time::timeout(Duration::from_secs(1), protocols.failed.cancelled())
            .await
            .unwrap();
        assert!(
            protocols
                .finish()
                .await
                .unwrap_err()
                .is::<tokio::task::JoinError>()
        );
    }

    #[tokio::test]
    async fn late_protocol_failure_rejects_completed_measurement() {
        let protocols = Protocols::new();
        protocols.drive(((), async { Ok(()) })).unwrap();
        protocols
            .drive(((), async { Err(rdma_io::Error::ConnectionFault("late")) }))
            .unwrap();
        let result = protocols.finish().await;
        assert!(protocols.failed.is_cancelled());
        assert!(matches!(
            result.unwrap_err().downcast_ref::<rdma_io::Error>(),
            Some(rdma_io::Error::ConnectionFault("late"))
        ));
    }

    #[test]
    fn reject_invalid_v3_ring_settings_before_listening() {
        let check = |transport, size, queue| validate("rh2", transport, size, queue, None);
        for depth in [1, 2] {
            assert!(check("read-ring", 1500, depth).is_err());
        }
        for transport in ["read-ring", "credit-ring"] {
            assert!(check(transport, 0, 0).is_err());
            assert!(check(transport, 65536, 0).is_err());
            check(transport, 1500, 0).unwrap();
            check(transport, 1500, 3).unwrap();
        }
    }

    #[tokio::test]
    async fn accept_failure_ends_the_run_instead_of_retrying() {
        let fail = || async { Err(rdma_io::Error::ConnectionFault("test accept failure")) };
        let incoming = RdmaIncoming::<SendRecvStream>::fail_fast(fail);
        let err = serve_connections(incoming, std::future::pending(), echo::stream_echo_conn)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("test accept failure"));
        let mut incoming = RdmaIncoming::<SendRecvStream>::fail_fast(fail);
        assert!(incoming.next().await.unwrap().is_err());
        assert!(incoming.next().await.is_none());
    }
}
