//! Completion Queue.

use std::sync::Arc;

use rdma_io_sys::*;

use crate::Result;
use crate::comp_channel::CompletionChannel;
use crate::device::Context;
use crate::error::{from_errno_code, from_poll_count, from_ptr};
use crate::wc::WorkCompletion;

/// Identity of a live CQ. The provider may reuse it after destruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CqId(pub(crate) usize);

/// An RDMA Completion Queue (`ibv_cq`).
pub struct CompletionQueue {
    pub(crate) inner: *mut ibv_cq,
    pub(crate) requested_cqe: i32,
    pub(crate) ctx: Arc<Context>,
    _channel: Option<Arc<CompletionChannel>>,
}

// Safety: ibv_cq is thread-safe (polling serialized by caller or lock).
unsafe impl Send for CompletionQueue {}
unsafe impl Sync for CompletionQueue {}

impl Drop for CompletionQueue {
    fn drop(&mut self) {
        let ret = unsafe { ibv_destroy_cq(self.inner) };
        if let Err(error) = from_errno_code(ret) {
            tracing::error!(%error, "ibv_destroy_cq failed");
        }
    }
}

impl CompletionQueue {
    /// Return the identity used to match notifications while this queue exists.
    pub fn id(&self) -> CqId {
        CqId(self.inner as usize)
    }

    /// Provider-reported entry count. Some providers report zero instead
    /// of the requested depth.
    pub fn capacity(&self) -> i32 {
        // SAFETY: The queue is live and this wrapper never resizes it.
        unsafe { (*self.inner).cqe }
    }

    /// Create a new CQ with `cqe` entries.
    pub fn new(ctx: Arc<Context>, cqe: i32) -> Result<Arc<Self>> {
        Ok(Arc::new(Self::create(ctx, cqe, None)?))
    }

    /// Poll up to `wc_buf.len()` completions.
    ///
    /// Returns the number of completions written to `wc_buf`.
    pub fn poll(&self, wc_buf: &mut [WorkCompletion]) -> Result<usize> {
        let n = unsafe {
            rdma_wrap_ibv_poll_cq(self.inner, wc_buf.len() as i32, wc_buf.as_mut_ptr().cast())
        };
        from_poll_count(n)
    }

    /// Request notification for the next completion.
    pub fn req_notify(&self, solicited_only: bool) -> Result<()> {
        from_errno_code(unsafe {
            rdma_wrap_ibv_req_notify_cq(self.inner, i32::from(solicited_only))
        })
        .map_err(Into::into)
    }

    /// Raw pointer (for advanced/FFI use).
    pub fn as_raw(&self) -> *mut ibv_cq {
        self.inner
    }

    /// Create a CQ associated with a completion channel.
    ///
    /// When completions arrive, the channel's fd becomes readable,
    /// enabling async notification via `epoll`/`kqueue`.
    pub fn with_comp_channel(
        ctx: Arc<Context>,
        cqe: i32,
        channel: &CompletionChannel,
    ) -> Result<Arc<Self>> {
        Ok(Arc::new(Self::create(ctx, cqe, Some(channel))?))
    }

    /// A QP can outlive the polling task. Keep the channel alive as long as
    /// the QP holds its CQs, including during quarantine.
    pub(crate) fn with_shared_channel(
        ctx: Arc<Context>,
        cqe: i32,
        channel: Arc<CompletionChannel>,
    ) -> Result<Arc<Self>> {
        let mut cq = Self::create(ctx, cqe, Some(&channel))?;
        cq._channel = Some(channel);
        Ok(Arc::new(cq))
    }

    fn create(ctx: Arc<Context>, cqe: i32, channel: Option<&CompletionChannel>) -> Result<Self> {
        let cq = from_ptr(unsafe {
            ibv_create_cq(
                ctx.inner,
                cqe,
                std::ptr::null_mut(), // cq_context
                channel.map_or(std::ptr::null_mut(), CompletionChannel::as_raw),
                0, // comp_vector
            )
        })?;
        Ok(Self {
            inner: cq,
            requested_cqe: cqe,
            ctx,
            _channel: None,
        })
    }
}

impl Context {
    /// Create a Completion Queue.
    pub fn create_cq(self: &Arc<Self>, cqe: i32) -> Result<Arc<CompletionQueue>> {
        CompletionQueue::new(Arc::clone(self), cqe)
    }
}
