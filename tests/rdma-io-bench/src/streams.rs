//! Shared stream server and FD-driven v3 adapters. Only setup is dynamic;
//! the workload runs on each concrete Tokio stream.

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::stream::{self, BoxStream, Stream, StreamExt};
use rdma_io::v3::stream::{
    CreditRingConfig, CreditRingStream, ReadRingConfig, ReadRingStream, SendRecvConfig,
    SendRecvStream,
};
use rdma_io::v3::{CompletionMode, DriverHandle, Listener, QueueDepths, RdmaDriver, TokioReactor};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tonic::transport::server::Connected;

use crate::common::{ClientOpts, ServerOpts};
use crate::{echo, grpc, h1};

type BenchResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ApiVersion {
    V1,
    V3,
}

impl ApiVersion {
    pub fn validate(
        self,
        mode: &str,
        transport: &str,
        require_mw: bool,
        size: usize,
        queue: usize,
    ) -> BenchResult {
        if self == Self::V3 {
            if !matches!(mode, "rh1" | "rh2" | "stream-echo")
                || !matches!(transport, "send-recv" | "read-ring" | "credit-ring")
            {
                return Err(
                    "--api-version v3 requires rh1, rh2 or stream-echo with an RDMA transport"
                        .into(),
                );
            }
            if require_mw {
                return Err("--require-mw is not supported by v3 streams".into());
            }
            if transport != "send-recv" && !(1..=65535).contains(&size) {
                return Err("v3 rings require --ring-max-msg in 1..=65535".into());
            }
            if transport == "read-ring" && queue != 0 && !(3..i32::MAX as usize).contains(&queue) {
                return Err("v3 read-ring requires --ring-queue-depth 0 or 3..=2147483646".into());
            }
        }
        Ok(())
    }
}

fn send_config(depth: usize) -> SendRecvConfig {
    let pools = rdma_io::send_recv_transport::SendRecvConfig::stream_with_depth(depth);
    let mut config = SendRecvConfig::default();
    config.send.buffer_count = pools.num_send_bufs;
    config.recv.buffer_count = pools.num_recv_bufs;
    config
}

fn read_config(size: usize, queue: usize, depth: usize) -> ReadRingConfig {
    let pipeline = if queue == 0 {
        (depth * 2).max(16)
    } else {
        queue
    };
    ReadRingConfig {
        max_message_size: size,
        send_pipeline: pipeline,
        recv_pipeline: pipeline,
        ..Default::default()
    }
}

fn credit_config(size: usize, queue: usize) -> rdma_io::Result<CreditRingConfig> {
    // v3 posts both data and credit notifications plus the token on the default RQ.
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
    work: impl AsyncFnOnce(DriverHandle, Arc<Protocols>) -> BenchResult<T>,
) -> BenchResult<T> {
    let (_probe, ctx) = echo::probe_device_context(addr).await?;
    let (handle, driver) = RdmaDriver::builder()
        .reactor(TokioReactor)
        .completion_mode(CompletionMode::Fd)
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
    tokio::time::timeout(Duration::from_secs(4), protocols.finish())
        .await
        .map_err(|_| "v3 ring progress shutdown timed out")??;
    result
}

#[derive(Clone)]
struct Connector<F>(F);

impl<F, Fut, S> tonic_tls::Transport for Connector<F>
where
    F: Fn() -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = rdma_io::Result<S>> + Send,
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    type Io = PostedIo<S>;
    type Error = rdma_io::Error;

    async fn connect(&self, _: &http::Uri) -> rdma_io::Result<Self::Io> {
        tokio::time::timeout(Duration::from_secs(15), (self.0)())
            .await
            .map_err(|_| rdma_io::Error::ConnectionFault("v3 stream setup timed out"))?
            .map(PostedIo)
    }
}

async fn client(
    connector: impl tonic_tls::Transport<Error = rdma_io::Error>,
    opts: &ClientOpts,
    mode: &str,
    transport: &str,
) -> BenchResult<crate::report::BenchResult> {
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
    let report = with_driver(addr, async |handle, protocols| match transport {
        "send-recv" => {
            let config = send_config(opts.in_flight);
            let open = move || {
                let driver = handle.clone();
                async move { SendRecvStream::connect(&driver, addr, config).await }
            };
            client(Connector(open), opts, mode, transport).await
        }
        "read-ring" => {
            let config = read_config(size, queue, opts.in_flight);
            let open = move || {
                let driver = handle.clone();
                let protocols = protocols.clone();
                async move { protocols.drive(ReadRingStream::connect(&driver, addr, config).await?) }
            };
            client(Connector(open), opts, mode, transport).await
        }
        "credit-ring" => {
            let config = credit_config(size, queue)?;
            let open = move || {
                let driver = handle.clone();
                let protocols = protocols.clone();
                async move { protocols.drive(CreditRingStream::connect(&driver, addr, config).await?) }
            };
            client(Connector(open), opts, mode, transport).await
        }
        _ => Err(format!("unsupported v3 transport: {transport}").into()),
    })
    .await?;
    report.print(&opts.report);
    Ok(())
}

// Only for v3 streams: a successful write has already posted every accepted
// byte. Match v1's socket-style flush at the OpenSSL BIO boundary.
struct PostedIo<S>(S);

impl<S> Connected for PostedIo<S> {
    type ConnectInfo = ();
    fn connect_info(&self) {}
}

impl<S: AsyncRead + Unpin> AsyncRead for PostedIo<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for PostedIo<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write_vectored(cx, bufs)
    }
    fn is_write_vectored(&self) -> bool {
        self.0.is_write_vectored()
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // OpenSSL treats WouldBlock from BIO_flush during handshake as a
        // fatal syscall error. Pending here means waiting only for local CQEs,
        // not unsent data. Surface ready errors and retain full shutdown drain.
        match Pin::new(&mut self.0).poll_flush(cx) {
            Poll::Pending => Poll::Ready(Ok(())),
            ready => ready,
        }
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

struct Incoming<S>(BoxStream<'static, rdma_io::Result<PostedIo<S>>>);

impl<S> Stream for Incoming<S> {
    type Item = rdma_io::Result<PostedIo<S>>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_next_unpin(cx)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> tonic_tls::Incoming for Incoming<S> {
    type Io = PostedIo<S>;
    type Error = rdma_io::Error;
}

pub async fn serve<I>(
    incoming: I,
    opts: &ServerOpts,
    mode: &str,
    shutdown: impl Future<Output = ()>,
) -> BenchResult
where
    I: tonic_tls::Incoming<Error = rdma_io::Error> + Unpin,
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
    I: tonic_tls::Incoming<Error = rdma_io::Error> + Unpin,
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

fn incoming<S, Fut>(
    listener: Listener,
    accept: impl Fn(Arc<Listener>) -> Fut + Send + 'static,
) -> Incoming<S>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    Fut: Future<Output = rdma_io::Result<S>> + Send + 'static,
{
    Incoming(
        stream::try_unfold(Arc::new(listener), move |listener| {
            let next = accept(listener.clone());
            async move { Ok(Some((PostedIo(next.await?), listener))) }
        })
        .boxed(),
    )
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
    with_driver(opts.bind, async |handle, protocols| {
        let listener = handle.listen(opts.bind).await?;
        eprintln!(
            "v3 server listening on {} ({mode}/{transport})",
            listener.local_addr()
        );
        match transport {
            "send-recv" => {
                let config = send_config(depth);
                let streams = incoming(listener, move |l| async move {
                    SendRecvStream::accept(&l, config).await
                });
                serve(streams, opts, mode, shutdown).await
            }
            "read-ring" => {
                let config = read_config(size, queue, depth);
                let streams = incoming(listener, move |l| {
                    let protocols = protocols.clone();
                    async move { protocols.drive(ReadRingStream::accept(&l, config).await?) }
                });
                serve(streams, opts, mode, shutdown).await
            }
            "credit-ring" => {
                let config = credit_config(size, queue)?;
                let streams = incoming(listener, move |l| {
                    let protocols = protocols.clone();
                    async move { protocols.drive(CreditRingStream::accept(&l, config).await?) }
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
    use tokio::io::DuplexStream;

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
        let check =
            |transport, size, queue| ApiVersion::V3.validate("rh2", transport, false, size, queue);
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
        let error = rdma_io::Error::ConnectionFault("test accept failure");
        let incoming = Incoming::<DuplexStream>(stream::iter([Err(error)]).boxed());
        let err = serve_connections(incoming, std::future::pending(), echo::stream_echo_conn)
            .await
            .unwrap_err();
        assert!(matches!(
            err.downcast_ref::<rdma_io::Error>(),
            Some(rdma_io::Error::ConnectionFault("test accept failure"))
        ));
    }
}
