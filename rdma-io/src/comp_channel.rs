//! Completion Channel for async CQ notification.
//!
//! Wraps `ibv_comp_channel` which provides a file descriptor that becomes
//! readable when an associated CQ has a completion event. This fd can be
//! registered with an async runtime's reactor (epoll/kqueue) for non-blocking
//! CQ notification.

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};
use std::sync::Arc;

use rdma_io_sys::*;

use crate::Result;
use crate::cq::{CompletionQueue, CqId};
use crate::device::Context;
use crate::error::{from_errno_code, from_ptr, from_ret_errno};

/// Safe wrapper around `ibv_comp_channel`.
///
/// Provides the file descriptor used for async CQ notification.
/// The fd is set to non-blocking mode at creation time.
pub struct CompletionChannel {
    inner: *mut ibv_comp_channel,
    _ctx: Arc<Context>,
}

// Safety: ibv_comp_channel is usable from any thread. The fd is a kernel resource.
unsafe impl Send for CompletionChannel {}
unsafe impl Sync for CompletionChannel {}

/// One outstanding CQ notification. Acknowledge before destroying the CQ.
#[must_use = "dropping the event acknowledges it immediately"]
pub struct CqEvent<'a> {
    _channel: &'a CompletionChannel,
    cq: *mut ibv_cq,
}

impl CqEvent<'_> {
    /// Identity of the completion queue that triggered this notification.
    pub fn id(&self) -> CqId {
        CqId(self.cq as usize)
    }

    /// Check whether this notification belongs to the supplied completion queue.
    pub fn matches(&self, cq: &CompletionQueue) -> bool {
        self.id() == cq.id()
    }

    /// Acknowledge now rather than at the end of the scope.
    pub fn ack(self) {
        drop(self);
    }
}

impl Drop for CqEvent<'_> {
    fn drop(&mut self) {
        // SAFETY: Each successful get creates one guard. CQ destruction
        // waits for acknowledgement of every retrieved notification.
        unsafe { ibv_ack_cq_events(self.cq, 1) };
    }
}

impl CompletionChannel {
    /// Create a new completion channel with non-blocking fd.
    pub fn new(ctx: &Arc<Context>) -> Result<Self> {
        let channel = Self {
            inner: from_ptr(unsafe { ibv_create_comp_channel(ctx.inner) })?,
            _ctx: Arc::clone(ctx),
        };
        set_nonblocking(channel.fd())?;
        Ok(channel)
    }

    /// Raw file descriptor (for async reactor registration).
    pub fn fd(&self) -> RawFd {
        unsafe { (*self.inner).fd }
    }

    /// Raw pointer (for CQ creation).
    pub(crate) fn as_raw(&self) -> *mut ibv_comp_channel {
        self.inner
    }

    /// Consume one CQ event notification (non-blocking).
    ///
    /// The guard acknowledges the notification on drop or explicit `ack`.
    /// Returns a `WouldBlock` I/O error if no event is available.
    pub fn get_cq_event(&self) -> Result<CqEvent<'_>> {
        let mut cq: *mut ibv_cq = std::ptr::null_mut();
        let mut ctx: *mut core::ffi::c_void = std::ptr::null_mut();
        let ret = unsafe { ibv_get_cq_event(self.inner, &mut cq, &mut ctx) };
        from_ret_errno(ret)?;
        Ok(CqEvent { _channel: self, cq })
    }
}

impl AsRawFd for CompletionChannel {
    fn as_raw_fd(&self) -> RawFd {
        self.fd()
    }
}

impl AsFd for CompletionChannel {
    fn as_fd(&self) -> BorrowedFd<'_> {
        // SAFETY: the channel owns the descriptor until destruction.
        unsafe { BorrowedFd::borrow_raw(self.fd()) }
    }
}

impl Drop for CompletionChannel {
    fn drop(&mut self) {
        let ret = unsafe { ibv_destroy_comp_channel(self.inner) };
        if let Err(error) = from_errno_code(ret) {
            tracing::error!(%error, "ibv_destroy_comp_channel failed");
        }
    }
}

/// Set a file descriptor to non-blocking mode.
pub(crate) fn set_nonblocking(fd: RawFd) -> Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(crate::Error::Verbs(io::Error::last_os_error()));
    }
    let ret = unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
    if ret < 0 {
        return Err(crate::Error::Verbs(io::Error::last_os_error()));
    }
    Ok(())
}
