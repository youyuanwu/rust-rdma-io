//! Protection Domain.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rdma_io_sys::*;

use crate::Result;
use crate::cq::CompletionQueue;
use crate::device::Context;
use crate::error::{from_errno_code, from_ptr};
use crate::mr::{AccessFlags, MemoryRegion, OwnedMemoryRegion};
use crate::qp::{QpInitAttr, QueuePair};

/// An RDMA Protection Domain (`ibv_pd`).
///
/// All memory registrations and QPs belong to a PD.
pub struct ProtectionDomain {
    pub(crate) inner: *mut ibv_pd,
    pub(crate) ctx: Arc<Context>,
    dedicated: AtomicBool,
}

// Safety: ibv_pd is thread-safe.
unsafe impl Send for ProtectionDomain {}
unsafe impl Sync for ProtectionDomain {}

impl Drop for ProtectionDomain {
    fn drop(&mut self) {
        let ret = unsafe { ibv_dealloc_pd(self.inner) };
        if let Err(error) = from_errno_code(ret) {
            tracing::error!(%error, "ibv_dealloc_pd failed");
        }
    }
}

impl ProtectionDomain {
    /// Allocate a new PD on the given context.
    pub fn new(ctx: Arc<Context>) -> Result<Arc<Self>> {
        let pd = from_ptr(unsafe { ibv_alloc_pd(ctx.inner) })?;
        Ok(Arc::new(Self {
            inner: pd,
            ctx,
            dedicated: AtomicBool::new(false),
        }))
    }

    /// Wrap a raw `ibv_pd` pointer.
    ///
    /// # Safety
    /// The pointer must be valid and the caller must ensure `ctx` is the
    /// correct parent context.
    pub unsafe fn from_raw(pd: *mut ibv_pd, ctx: Arc<Context>) -> Arc<Self> {
        Arc::new(Self {
            inner: pd,
            ctx,
            dedicated: AtomicBool::new(false),
        })
    }

    // Called only on a fresh CM PD, before it escapes the driver.
    pub(crate) fn seal_qp_creation(&self) {
        self.dedicated.store(true, Ordering::Release);
    }

    pub(crate) fn check_qp_creation(&self) -> Result<()> {
        if self.dedicated.load(Ordering::Acquire) {
            return Err(crate::Error::InvalidArg(
                "dedicated v3 connection PD cannot create another QP".into(),
            ));
        }
        Ok(())
    }

    /// Register a borrowed memory region.
    ///
    /// The returned `MemoryRegion` borrows `buf` and keeps `self` alive via `Arc`.
    pub fn reg_mr<'a>(
        self: &Arc<Self>,
        buf: &'a mut [u8],
        access: AccessFlags,
    ) -> Result<MemoryRegion<'a>> {
        let mr = from_ptr(unsafe {
            ibv_reg_mr(
                self.inner,
                buf.as_mut_ptr().cast(),
                buf.len(),
                access.bits() as i32,
            )
        })?;
        Ok(MemoryRegion {
            inner: mr,
            _pd: Arc::clone(self),
            _lifetime: std::marker::PhantomData,
        })
    }

    /// Register an owned memory region.
    ///
    /// Moves the allocation into the [`OwnedMemoryRegion`] without resizing it.
    pub fn reg_mr_owned(
        self: &Arc<Self>,
        buf: Vec<u8>,
        access: AccessFlags,
    ) -> Result<OwnedMemoryRegion> {
        OwnedMemoryRegion::register(self, buf, access)
    }

    /// Create a Queue Pair on this PD.
    pub fn create_qp(
        self: &Arc<Self>,
        send_cq: &Arc<CompletionQueue>,
        recv_cq: &Arc<CompletionQueue>,
        init_attr: &QpInitAttr,
    ) -> Result<QueuePair> {
        self.check_qp_creation()?;
        let mut raw_attr = init_attr.to_raw(Some(send_cq), Some(recv_cq));
        let qp = from_ptr(unsafe { ibv_create_qp(self.inner, &mut raw_attr) })?;
        Ok(QueuePair {
            // SAFETY: QueuePair owns the newly created QP until drop.
            inner: unsafe { crate::qp::QpHandle::new(qp) },
            _pd: Arc::clone(self),
            _send_cq: Arc::clone(send_cq),
            _recv_cq: Arc::clone(recv_cq),
        })
    }

    /// Raw pointer (for advanced/FFI use).
    pub fn as_raw(&self) -> *mut ibv_pd {
        self.inner
    }

    /// The parent context.
    pub fn context(&self) -> &Arc<Context> {
        &self.ctx
    }
}

impl Context {
    /// Allocate a Protection Domain.
    pub fn alloc_pd(self: &Arc<Self>) -> Result<Arc<ProtectionDomain>> {
        ProtectionDomain::new(Arc::clone(self))
    }
}
