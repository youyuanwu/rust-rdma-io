//! Error types for the RDMA safe API.

use std::io;

/// Result type alias using [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// Errors returned by RDMA operations.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A native RDMA call failed.
    #[error("ibverbs error: {0}")]
    Verbs(#[from] io::Error),

    /// No RDMA devices found on this system.
    #[error("no RDMA devices found")]
    NoDevices,

    /// The requested device was not found.
    #[error("device not found: {0}")]
    DeviceNotFound(String),

    /// An invalid argument was supplied.
    #[error("invalid argument: {0}")]
    InvalidArg(String),

    /// A work completion finished with an error status.
    #[error("work completion error: {status} (vendor_err={vendor_err:#x})")]
    WorkCompletion {
        /// The WC status code.
        status: u32,
        /// Vendor-specific error code.
        vendor_err: u32,
    },

    /// Non-blocking operation would block (EAGAIN/EWOULDBLOCK).
    #[error("operation would block")]
    WouldBlock,

    /// All operation slots in this direction are held by completed tickets.
    #[error("operation budget exhausted; collect or drop completed tickets before retrying")]
    UncollectedResults,

    /// A terminal fault requires the affected connection or driver to stop.
    #[error("connection fault: {0}")]
    ConnectionFault(&'static str),

    /// The listener can no longer accept connections, even on a fresh attempt.
    #[error("listener closed: {0}")]
    ListenerClosed(&'static str),

    /// A setup, handshake or forced drain exceeded its deadline.
    #[error("timed out: {0}")]
    Timeout(&'static str),
}

/// Verbs calls returning zero or an errno value directly. Some providers
/// return the negated errno; neither convention uses thread-local errno.
pub(crate) fn from_errno_code(ret: i32) -> io::Result<()> {
    if ret == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(ret.saturating_abs()))
    }
}

/// `ibv_poll_cq` promises a count or a negative status, not an errno.
pub(crate) fn from_poll_count(ret: i32) -> Result<usize> {
    usize::try_from(ret)
        .map_err(|_| io::Error::other(format!("ibv_poll_cq failed with status {ret}")).into())
}

/// Calls returning zero on success and -1 with errno set on failure.
pub(crate) fn from_ret_errno(ret: i32) -> Result<()> {
    if ret == 0 {
        Ok(())
    } else {
        Err(Error::Verbs(io::Error::last_os_error()))
    }
}

/// Convert a nullable pointer return to `Result`, using `errno` on failure.
pub(crate) fn from_ptr<T>(ptr: *mut T) -> Result<*mut T> {
    if ptr.is_null() {
        Err(Error::Verbs(io::Error::last_os_error()))
    } else {
        Ok(ptr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_errno_and_poll_counts_have_distinct_conventions() {
        for status in [libc::ENOMEM, -libc::ENOMEM] {
            assert_eq!(
                from_errno_code(status).unwrap_err().raw_os_error(),
                Some(libc::ENOMEM)
            );
        }
        assert_eq!(from_poll_count(0).unwrap(), 0);
        assert_eq!(from_poll_count(12).unwrap(), 12);
        let Err(Error::Verbs(error)) = from_poll_count(-1) else {
            panic!("negative CQ status must fail");
        };
        assert_eq!(error.raw_os_error(), None);
        assert!(error.to_string().contains("-1"));
    }
}
