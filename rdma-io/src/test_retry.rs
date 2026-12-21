use super::{Error, Result};
use std::time::Duration;

// Share the loop without requiring a Tokio runtime in blocking CM tests.
macro_rules! retry_port {
    ($operation:expr, $setup:expr, $delay:ident => $wait:expr) => {{
        let mut attempt = 1;
        loop {
            match $setup {
                Err(Error::Verbs(error))
                    if error.kind() == std::io::ErrorKind::AddrInUse && attempt < 5 =>
                {
                    tracing::warn!(operation = $operation, attempt, %error, "CM port in use, retrying");
                    let $delay = Duration::from_millis(100 * attempt);
                    $wait;
                    attempt += 1;
                }
                result => break result,
            }
        }
    }};
}

/// RDMA CM may select a port that SIW cannot subsequently bind in TCP.
/// Start fresh so CM can select another port; never retry application I/O.
pub async fn retry_addr_in_use<T, F: Future<Output = Result<T>>>(
    operation: &str,
    mut setup: impl FnMut() -> F,
) -> Result<T> {
    retry_port!(operation, setup().await, delay => tokio::time::sleep(delay).await)
}

/// Blocking counterpart of [`retry_addr_in_use`] for synchronous CM tests.
pub fn retry_addr_in_use_sync<T>(
    operation: &str,
    mut setup: impl FnMut() -> Result<T>,
) -> Result<T> {
    retry_port!(operation, setup(), delay => std::thread::sleep(delay))
}
