//! Copy-only access to library-owned heap memory registered for RDMA.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, RwLockReadGuard};

use super::{RemoteAccess, RemoteRegion};
use crate::mr::{AccessFlags, OwnedMemoryRegion};
use crate::pd::ProtectionDomain;
use crate::{Error, Result};

/// A zero-filled Rust `Vec<u8>` registered with `ibv_reg_mr`, not a Linux
/// DMA-BUF. Local readers copy bytes out without borrowing the shared payload.
///
/// Registration alone does not publish a remote key. Transfer ownership
/// to [`super::QueuePair::publish_shared`] to grant remote writes.
///
/// # Platform limitations
///
/// Assumes coherent Linux registered memory and an external DMA or kernel
/// writer. Volatile loads do not synchronize Rust threads. Concurrent copy
/// is not a snapshot, and Rust has no portable contract for arbitrary
/// external modifications of heap allocations.
pub struct SharedRegisteredMemory {
    closing: AtomicBool,
    registration: RwLock<Option<OwnedMemoryRegion>>,
}

/// # Safety
/// `base` must point to `len` initialized bytes kept alive throughout the
/// copy. Only external I/O may modify them; the destination must be disjoint.
unsafe fn copy_from_io(base: *const u8, len: usize, offset: usize, dst: &mut [u8]) -> Result<()> {
    if offset > len || dst.len() > len - offset {
        return Err(Error::InvalidArg("copy exceeds shared registration".into()));
    }
    let (blocks, tail) = dst.as_chunks_mut::<16>();
    // SAFETY: preserve the allocation's provenance. Both loads have alignment
    // one, stay in the checked range and accept every bit pattern, even torn.
    unsafe {
        let mut src = base.add(offset);
        for block in blocks {
            *block = src.cast::<[u8; 16]>().read_volatile();
            src = src.add(16);
        }
        for byte in tail {
            *byte = src.read_volatile();
            src = src.add(1);
        }
    }
    Ok(())
}

impl SharedRegisteredMemory {
    /// Allocate and register a zero-filled heap buffer for remote writes.
    pub fn register(pd: &Arc<ProtectionDomain>, capacity: usize) -> Result<Self> {
        if capacity == 0 || capacity > isize::MAX as usize {
            return Err(Error::InvalidArg("invalid shared registration size".into()));
        }
        if !cfg!(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )) {
            return Err(Error::InvalidArg(
                "unsupported shared memory backend".into(),
            ));
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(capacity)
            .map_err(|err| Error::InvalidArg(format!("cannot allocate shared buffer: {err}")))?;
        bytes.resize(capacity, 0);
        let access = AccessFlags::LOCAL_WRITE | AccessFlags::REMOTE_WRITE;
        let mr = pd.reg_mr_owned(bytes, access)?;
        Ok(Self {
            closing: AtomicBool::new(false),
            registration: RwLock::new(Some(mr)),
        })
    }

    pub(super) fn descriptor(&self, pd: &Arc<ProtectionDomain>) -> Result<RemoteRegion> {
        let hold = self.acquire()?;
        let mr = hold.as_ref().unwrap();
        if !Arc::ptr_eq(pd, mr.pd()) {
            return Err(Error::InvalidArg(
                "shared registration belongs to another PD".into(),
            ));
        }
        RemoteRegion::new(mr.addr(), mr.rkey(), mr.buffer().len(), RemoteAccess::Write)
    }

    fn acquire(&self) -> Result<RwLockReadGuard<'_, Option<OwnedMemoryRegion>>> {
        // Only close takes the write lock. Don't queue behind a closer
        // that may itself be waiting for a copy to finish.
        let hold = self
            .registration
            .try_read()
            .map_err(|_| Error::ConnectionFault("shared registration unavailable"))?;
        if self.closing.load(Ordering::Acquire) {
            return Err(Error::ConnectionFault("shared registration closing"));
        }
        Ok(hold)
    }

    /// Copy the complete range into private storage. The result is not an
    /// atomic snapshot: concurrent writes may mix old and new bytes.
    /// Errors leave the destination untouched.
    pub fn read_into(&self, offset: usize, dst: &mut [u8]) -> Result<()> {
        let hold = self.acquire()?;
        let bytes = hold.as_ref().unwrap().buffer();
        // SAFETY: the guard prevents deregistration during the copy.
        // Vec::as_ptr borrows no payload bytes, and no local writer has access.
        unsafe { copy_from_io(bytes.as_ptr(), bytes.len(), offset, dst) }
    }

    /// Stop admitting copies and wait for active copies before deregistering
    /// this unpublished buffer. Failure retains the allocation and PD.
    pub fn close(&self) -> Result<()> {
        if self.closing.swap(true, Ordering::AcqRel) {
            return Err(Error::ConnectionFault(
                "shared registration already closing",
            ));
        }
        let registration = self.registration.write().unwrap().take().unwrap();
        registration.into_vec().map(drop)
    }
}

#[cfg(test)]
mod tests;
