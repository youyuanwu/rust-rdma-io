//! Shared plumbing for the protocol benchmark modes (`grpc`, `h1`).
//!
//! Holds the option bundles the client/server binaries build from their CLI
//! args and hand to the per-protocol modules, plus the connection-retry helper.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

/// Client-side run parameters shared by all gRPC/HTTP benchmark modes.
///
/// The binary builds this once from its CLI `Args` (after selecting and
/// constructing the RDMA transport) and passes it to the per-protocol client
/// runners, mirroring how `echo` takes explicit parameters instead of the
/// binary-local `Args` struct.
#[derive(Clone, Debug)]
pub struct ClientOpts {
    pub completion_mode: crate::streams::PollMode,
    pub connect: SocketAddr,
    pub connections: usize,
    pub threads: usize,
    /// Concurrent in-flight RPCs per connection (h2). HTTP/1.1 has no
    /// multiplexing and treats this as 1.
    pub in_flight: usize,
    pub warmup: u64,
    pub duration: u64,
    /// Payload size in bytes; the runner builds the request body from this.
    pub payload: usize,
    /// Open-loop target request rate (req/s) split across `connections`; `None`
    /// runs the default closed-loop saturation load. Used by the `rh1`/`tcp1`
    /// HTTP/1.1 clients (and threaded to `echo` via explicit args).
    pub target_rps: Option<u64>,
    pub cert: PathBuf,
    pub key: PathBuf,
    pub report: String,
}

/// Server-side run parameters shared by all gRPC/HTTP benchmark modes.
#[derive(Clone, Debug)]
pub struct ServerOpts {
    pub bind: SocketAddr,
    pub connections: usize,
    pub payload: usize,
    pub completion_mode: crate::streams::PollMode,
    pub cert: PathBuf,
    pub key: PathBuf,
}

/// Establish one connection with bounded retries and backoff.
///
/// read-ring's RDMA-CM is flaky under connect churn on the Azure MANA RoCEv2
/// preview: a connection can transiently fail the handshake ("expected
/// Established, got Unreachable") or hang mid-handshake. A single-attempt connect
/// would abort the entire benchmark whenever any one of the N connections trips,
/// masking data-path results as setup flakiness. Retry each connection up to
/// `MAX_ATTEMPTS` times with linear backoff; bound every attempt with
/// `per_attempt` so a hung handshake is retried rather than blocking forever.
pub async fn connect_with_retry<T, F, Fut>(
    what: &str,
    per_attempt: Duration,
    make: F,
) -> Result<T, Box<dyn std::error::Error>>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, Box<dyn std::error::Error>>>,
{
    retry_connect(what, per_attempt, make).await
}

pub(crate) async fn retry_connect<T, E, F, Fut>(
    what: &str,
    per_attempt: Duration,
    mut make: F,
) -> Result<T, E>
where
    E: std::fmt::Display + From<std::io::Error>,
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    const MAX_ATTEMPTS: u32 = 5;
    for attempt in 1..=MAX_ATTEMPTS {
        let error = match tokio::time::timeout(per_attempt, make()).await {
            Ok(Ok(v)) => return Ok(v),
            Ok(Err(e)) => e,
            Err(_) => std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("connect timed out after {per_attempt:?}"),
            )
            .into(),
        };
        eprintln!("{what}: connect attempt {attempt}/{MAX_ATTEMPTS} failed: {error}");
        if attempt == MAX_ATTEMPTS {
            return Err(error);
        }
        tokio::time::sleep(Duration::from_millis(200 * u64::from(attempt))).await;
    }
    unreachable!("at least one attempt")
}
