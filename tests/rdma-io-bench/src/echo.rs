//! Fixed-size byte echo over v3 RDMA streams and a raw TCP baseline.

use std::collections::VecDeque;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hdrhistogram::Histogram;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, Semaphore};

use crate::common::{ClientOpts, connect_with_retry};
use crate::load::RateSchedule;
use crate::metrics::spawn_resource_sampler;
use crate::report::BenchResult;

const CONNECT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(30);

fn new_histogram() -> Histogram<u64> {
    Histogram::<u64>::new_with_bounds(1, 60_000_000, 3).expect("create histogram")
}

/// Per-connection open-loop rate: the run's total `--target-rps` split evenly
/// across `connections`. `None` (no `--target-rps`) means closed-loop.
fn per_conn_rate(target_rps: Option<u64>, connections: usize) -> Option<f64> {
    target_rps.map(|r| r as f64 / connections.max(1) as f64)
}

/// Log a failed connect attempt and back off, returning `true` if the caller
/// should retry. Transient CM setup failures (e.g. the MANA RoCEv2 preview's
/// intermittent "Unreachable"/"Rejected" or a hung handshake at high connection
/// counts) usually succeed on a later attempt, so a small bounded retry avoids
/// aborting the whole run on one flaky connection. Returns `false` once
/// `retries` is exhausted, signalling the caller to propagate the error. The
/// backoff grows linearly (200ms × attempt).
async fn backoff_or_giveup(
    what: &str,
    tries: u32,
    retries: u32,
    err: &dyn std::fmt::Display,
) -> bool {
    if tries >= retries {
        return false;
    }
    let backoff = Duration::from_millis(200 * (tries as u64 + 1));
    eprintln!(
        "{what} connect attempt {} failed ({err}); retrying in {}ms...",
        tries + 1,
        backoff.as_millis()
    );
    tokio::time::sleep(backoff).await;
    true
}

/// Print an assembled [`BenchResult`] in the requested format.
#[allow(clippy::too_many_arguments)]
fn report_result(
    hist: &Histogram<u64>,
    mode: &str,
    transport: &str,
    connections: usize,
    threads: usize,
    in_flight: usize,
    duration: u64,
    payload: usize,
    errors: u64,
    cpu_seconds: f64,
    peak_rss_kb: u64,
    target_rps: Option<f64>,
    report: &str,
) {
    let result = BenchResult::from_histogram(
        hist,
        mode,
        transport,
        connections,
        threads,
        in_flight,
        duration,
        payload,
        errors,
    )
    .with_resource_usage(cpu_seconds, peak_rss_kb)
    .with_target_rps(target_rps);
    match report {
        "json" => result.print_json(),
        _ => result.print_text(),
    }
}

// ---------------------------------------------------------------------------
// Raw TCP echo baseline
// ---------------------------------------------------------------------------

/// TCP echo client for one connection, with `target` requests outstanding.
///
/// Uses a semaphore to bound outstanding requests and a shared FIFO of send
/// timestamps to match fixed-size responses back to requests. The server echoes
/// bytes verbatim, so each `payload`-sized read is exactly one response.
async fn tcp_client_conn(
    stream: TcpStream,
    payload: Arc<[u8]>,
    target: usize,
    warmup_deadline: Instant,
    bench_deadline: Instant,
    open_loop: Option<f64>,
) -> (Histogram<u64>, u64) {
    let (mut rd, mut wr) = stream.into_split();
    let plen = payload.len();
    let sem = Arc::new(Semaphore::new(target));
    let times: Arc<Mutex<VecDeque<Instant>>> =
        Arc::new(Mutex::new(VecDeque::with_capacity(target + 2)));

    let sem_w = sem.clone();
    let times_w = times.clone();
    let writer = tokio::spawn(async move {
        let mut errs = 0u64;
        // Open-loop: pace at the per-connection rate and stamp each request with
        // its scheduled time; closed-loop: issue as fast as the permit allows and
        // stamp with the actual send time.
        let mut sched = open_loop.map(|rate| RateSchedule::new(rate, Instant::now()));
        while Instant::now() < bench_deadline {
            if let Some(s) = &sched {
                let next = s.next_scheduled();
                if Instant::now() < next {
                    let wake = tokio::time::Instant::from_std(next.min(bench_deadline));
                    tokio::time::sleep_until(wake).await;
                    if Instant::now() >= bench_deadline {
                        break;
                    }
                }
            }
            // Bound outstanding requests; a permit is returned by the reader.
            let permit = match sem_w.acquire().await {
                Ok(p) => p,
                Err(_) => break, // semaphore closed => stop
            };
            permit.forget();
            let stamp = match &mut sched {
                Some(s) => s.issue(),
                None => Instant::now(),
            };
            times_w.lock().await.push_back(stamp);
            if wr.write_all(&payload[..]).await.is_err() {
                errs += 1;
                break;
            }
        }
        errs
    });

    let mut hist = new_histogram();
    let mut errs = 0u64;
    let mut buf = vec![0u8; plen];
    let deadline = tokio::time::Instant::from_std(bench_deadline);
    loop {
        if Instant::now() >= bench_deadline {
            break;
        }
        match tokio::time::timeout_at(deadline, rd.read_exact(&mut buf)).await {
            Err(_elapsed) => break,
            Ok(Ok(_)) => {
                let done = Instant::now();
                let start = times.lock().await.pop_front();
                if let Some(start) = start {
                    let in_window = if open_loop.is_some() {
                        done >= warmup_deadline
                    } else {
                        start >= warmup_deadline
                    };
                    if in_window {
                        let us = done.saturating_duration_since(start).as_micros() as u64;
                        let _ = hist.record(us);
                    }
                }
                sem.add_permits(1);
            }
            Ok(Err(_)) => {
                errs += 1;
                break;
            }
        }
    }

    // Stop the writer and collect its error count.
    sem.close();
    if let Ok(werrs) = writer.await {
        errs += werrs;
    }
    (hist, errs)
}

/// Run the raw-TCP echo client (baseline for the RDMA transports).
#[allow(clippy::too_many_arguments)]
pub async fn run_tcp_echo_client(
    addr: SocketAddr,
    connections: usize,
    connect_retries: u32,
    in_flight: usize,
    payload: usize,
    warmup: u64,
    duration: u64,
    threads: usize,
    target_rps: Option<u64>,
    report: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let payload_buf: Arc<[u8]> = vec![b'x'; payload].into();

    let mut streams = Vec::with_capacity(connections);
    for _ in 0..connections {
        let mut tries = 0u32;
        let stream = loop {
            match tokio::time::timeout(CONNECT_ATTEMPT_TIMEOUT, TcpStream::connect(addr)).await {
                Ok(Ok(s)) => break s,
                Ok(Err(e)) => {
                    if !backoff_or_giveup("tcp", tries, connect_retries, &e).await {
                        return Err(e.into());
                    }
                }
                Err(_) => {
                    let e = format!("connect timed out after {CONNECT_ATTEMPT_TIMEOUT:?}");
                    if !backoff_or_giveup("tcp", tries, connect_retries, &e).await {
                        return Err(e.into());
                    }
                }
            }
            tries += 1;
        };
        stream.set_nodelay(true)?;
        streams.push(stream);
    }
    eprintln!(
        "Connected {connections} echo clients to {addr} \
         (mode=echo, transport=tcp, in_flight={in_flight}, threads={threads})"
    );

    let target = in_flight.max(1);
    let open_loop = per_conn_rate(target_rps, connections);
    let warmup_deadline = Instant::now() + Duration::from_secs(warmup);
    let bench_deadline = warmup_deadline + Duration::from_secs(duration);
    eprintln!("Warming up {warmup}s, then benchmarking {duration}s...");

    let sampler = spawn_resource_sampler(warmup_deadline, bench_deadline);

    let mut handles = Vec::with_capacity(connections);
    for stream in streams {
        let p = payload_buf.clone();
        handles.push(tokio::spawn(tcp_client_conn(
            stream,
            p,
            target,
            warmup_deadline,
            bench_deadline,
            open_loop,
        )));
    }

    let mut merged = new_histogram();
    let mut errors = 0u64;
    for (i, h) in handles.into_iter().enumerate() {
        match h.await {
            Ok((hist, errs)) => {
                errors += errs;
                merged.add(&hist).expect("merge histograms");
            }
            Err(e) => tracing::warn!(conn_id = i, error = %e, "tcp echo client task panicked"),
        }
    }

    let (cpu_seconds, peak_rss) = sampler.await.unwrap_or((0.0, 0));

    report_result(
        &merged,
        "echo",
        "tcp",
        connections,
        threads,
        target,
        duration,
        payload,
        errors,
        cpu_seconds,
        peak_rss,
        target_rps.map(|r| r as f64),
        report,
    );
    Ok(())
}

// Poll both directions from one task and track partial I/O explicitly.
async fn stream_client_conn(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    payload: Arc<[u8]>,
    depth: usize,
    warmup: Instant,
    end: Instant,
    open_loop: Option<f64>,
) -> std::io::Result<Histogram<u64>> {
    let (mut rd, mut wr) = tokio::io::split(stream);
    let mut hist = new_histogram();
    let mut sent = VecDeque::with_capacity(depth);
    let mut reply = vec![0; payload.len()];
    let (mut written, mut read) = (0, 0);
    let mut schedule = open_loop.map(|rate| RateSchedule::new(rate, Instant::now()));
    // Stop issuing requests at the deadline but finish the pipeline before
    // closing. Dropping a live v3 ring requests abort, not a graceful close.
    let deadline = tokio::time::sleep_until((end + Duration::from_secs(3)).into());
    tokio::pin!(deadline);
    loop {
        let now = Instant::now();
        let measuring = now < end;
        if !measuring && sent.is_empty() {
            break;
        }
        // Pace only the first byte. Keep draining replies between scheduled
        // sends and complete any partial request even after the cutoff.
        let can_start = measuring && written == 0 && sent.len() < depth;
        let next = schedule.as_ref().map_or(now, RateSchedule::next_scheduled);
        tokio::select! {
            biased;
            _ = &mut deadline => return Err(std::io::ErrorKind::TimedOut.into()),
            _ = async { tokio::time::sleep_until(next.min(end).into()).await },
                if can_start && next > now => continue,
            n = wr.write(&payload[written..]), if written != 0 || (can_start && next <= now) => {
                let n = n?;
                if n == 0 {
                    return Err(std::io::ErrorKind::WriteZero.into());
                }
                if written == 0 {
                    sent.push_back(schedule.as_mut().map_or_else(Instant::now, RateSchedule::issue));
                }
                written += n;
                if written == payload.len() {
                    written = 0;
                }
            }
            n = rd.read(&mut reply[read..]), if !sent.is_empty() => {
                let n = n?;
                if n == 0 {
                    return Err(std::io::ErrorKind::UnexpectedEof.into());
                }
                read += n;
                if read == payload.len() {
                    let stamp = sent.pop_front().expect("outstanding request");
                    let now = Instant::now();
                    let in_window = if open_loop.is_some() { now >= warmup } else { stamp >= warmup };
                    if in_window && now < end {
                        let _ = hist.record(now.duration_since(stamp).as_micros() as u64);
                    }
                    read = 0;
                }
            }
        }
    }
    tokio::time::timeout(Duration::from_secs(3), wr.shutdown()).await??;
    Ok(hist)
}

/// Reads can split or coalesce writes; count only complete replies.
pub async fn run_stream_client(
    connector: impl tonic_tls::Transport<Error = rdma_io::Error>,
    opts: &ClientOpts,
    transport: &str,
) -> Result<BenchResult, Box<dyn std::error::Error>> {
    if opts.payload == 0 || opts.in_flight == 0 || opts.connections == 0 {
        return Err("stream-echo requires nonzero payload, in-flight and connections".into());
    }
    let uri = format!("http://{}", opts.connect).parse()?;
    let mut streams = Vec::with_capacity(opts.connections);
    for i in 0..opts.connections {
        streams.push(
            connect_with_retry(
                &format!("stream-echo conn {i}"),
                Duration::from_secs(15),
                || async { Ok(connector.connect(&uri).await?) },
            )
            .await?,
        );
    }
    let payload: Arc<[u8]> = vec![b'x'; opts.payload].into();
    let warmup = Instant::now() + Duration::from_secs(opts.warmup);
    let end = warmup + Duration::from_secs(opts.duration);
    let sampler = spawn_resource_sampler(warmup, end);
    let mut tasks = tokio::task::JoinSet::new();
    for stream in streams {
        tasks.spawn(stream_client_conn(
            stream,
            payload.clone(),
            opts.in_flight,
            warmup,
            end,
            per_conn_rate(opts.target_rps, opts.connections),
        ));
    }
    let mut merged = new_histogram();
    while let Some(done) = tasks.join_next().await {
        let hist = done??;
        if hist.is_empty() {
            return Err("stream-echo connection completed no measured requests".into());
        }
        merged.add(&hist)?;
    }
    let (cpu, rss) = sampler.await?;
    let result = BenchResult::from_histogram(
        &merged,
        "stream-echo",
        transport,
        opts.connections,
        opts.threads,
        opts.in_flight,
        opts.duration,
        opts.payload,
        0,
    )
    .with_resource_usage(cpu, rss)
    .with_target_rps(opts.target_rps.map(|rate| rate as f64));
    Ok(result)
}

/// Echo loop for one accepted byte stream: read bytes, write them back.
pub(crate) async fn stream_echo_conn(mut stream: impl AsyncRead + AsyncWrite + Unpin) {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match stream.read(&mut buf).await {
            Ok(0) => break, // peer closed
            Ok(n) => {
                if stream.write_all(&buf[..n]).await.is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

#[tokio::test]
async fn stream_echo_pipelines_across_partial_reads_and_writes() {
    let (client, server) = tokio::io::duplex(11);
    let echo = tokio::spawn(stream_echo_conn(server));
    let now = Instant::now();
    let hist = stream_client_conn(
        client,
        vec![b'x'; 64].into(),
        4,
        now,
        now + Duration::from_millis(200),
        None,
    )
    .await
    .unwrap();
    assert!(hist.len() > 4);
    echo.await.unwrap();
}

#[tokio::test]
async fn open_loop_paces_requests_not_fragments() {
    let (client, server) = tokio::io::duplex(11);
    let echo = tokio::spawn(stream_echo_conn(server));
    let now = Instant::now();
    let hist = stream_client_conn(
        client,
        vec![b'x'; 64].into(),
        4,
        now,
        now + Duration::from_millis(150),
        Some(1.0),
    )
    .await
    .unwrap();
    assert_eq!(hist.len(), 1);
    echo.await.unwrap();
}

/// Run the raw-TCP echo server: accept until `shutdown` resolves, spawning a
/// byte-echo loop per connection.
pub async fn run_tcp_echo_server<S>(
    bind: SocketAddr,
    shutdown: S,
) -> Result<(), Box<dyn std::error::Error>>
where
    S: Future<Output = ()>,
{
    let listener = TcpListener::bind(bind).await?;
    eprintln!("Echo server listening on {bind} (mode=echo, transport=tcp)");

    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            res = listener.accept() => {
                match res {
                    Ok((stream, _)) => {
                        let _ = stream.set_nodelay(true);
                        tokio::spawn(stream_echo_conn(stream));
                    }
                    Err(e) => tracing::warn!(error = %e, "tcp echo accept failed"),
                }
            }
        }
    }

    eprintln!("Echo server draining");
    Ok(())
}
