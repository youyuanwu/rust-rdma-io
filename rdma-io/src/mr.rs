//! Memory Region.

use std::sync::Arc;
use std::sync::atomic::AtomicU32;

use rdma_io_sys::*;

use crate::Result;
use crate::error::{from_errno_code, from_ptr};
use crate::pd::ProtectionDomain;

#[cfg(not(test))]
use {rdma_io_sys::ibv_dereg_mr as deregister_owned, std::mem::forget as quarantine};
#[cfg(test)]
pub(crate) mod release_test;
#[cfg(test)]
use release_test::{deregister_owned, quarantine};

bitflags::bitflags! {
    /// Memory access flags for memory registration.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct AccessFlags: u32 {
        /// Allow the local adapter to write into the region.
        const LOCAL_WRITE = IBV_ACCESS_LOCAL_WRITE;
        /// Allow peer RDMA WRITEs; also requires `LOCAL_WRITE`.
        const REMOTE_WRITE = IBV_ACCESS_REMOTE_WRITE;
        /// Allow peer RDMA READs.
        const REMOTE_READ = IBV_ACCESS_REMOTE_READ;
        /// Allow peer atomic operations; also requires `LOCAL_WRITE`.
        const REMOTE_ATOMIC = IBV_ACCESS_REMOTE_ATOMIC;
        /// Permit binding a memory window to this region.
        const MW_BIND = IBV_ACCESS_MW_BIND;
        /// Address the region by offsets from zero instead of virtual addresses.
        const ZERO_BASED = IBV_ACCESS_ZERO_BASED;
        /// Request on-demand paging of the registered memory.
        const ON_DEMAND = IBV_ACCESS_ON_DEMAND;
        /// Promise that the region is backed by huge pages for explicit on-demand paging.
        const HUGETLB = IBV_ACCESS_HUGETLB;
        /// Allow the adapter to relax ordering of incoming writes to this region.
        const RELAXED_ORDERING = IBV_ACCESS_RELAXED_ORDERING;
    }
}

/// A borrowed memory region (`ibv_mr`).
///
/// Borrows the user buffer for its lifetime `'a` and keeps the PD alive
/// via `Arc`.
pub struct MemoryRegion<'a> {
    pub(crate) inner: *mut ibv_mr,
    pub(crate) _pd: Arc<ProtectionDomain>,
    pub(crate) _lifetime: std::marker::PhantomData<&'a mut [u8]>,
}

// Safety: ibv_mr is thread-safe once registered.
unsafe impl Send for MemoryRegion<'_> {}
unsafe impl Sync for MemoryRegion<'_> {}

impl Drop for MemoryRegion<'_> {
    fn drop(&mut self) {
        let ret = unsafe { ibv_dereg_mr(self.inner) };
        if let Err(error) = from_errno_code(ret) {
            tracing::error!(%error, "ibv_dereg_mr failed");
        }
    }
}

impl MemoryRegion<'_> {
    /// The local key for this MR.
    pub fn lkey(&self) -> u32 {
        unsafe { (*self.inner).lkey }
    }

    /// The remote key for this MR.
    pub fn rkey(&self) -> u32 {
        unsafe { (*self.inner).rkey }
    }

    /// The registered address.
    pub fn addr(&self) -> *mut u8 {
        unsafe { (*self.inner).addr.cast() }
    }

    /// The registered length.
    pub fn length(&self) -> usize {
        unsafe { (*self.inner).length }
    }

    /// Raw pointer (for advanced/FFI use).
    pub fn as_raw(&self) -> *mut ibv_mr {
        self.inner
    }
}

/// Owns a fixed allocation and its PD until successful deregistration.
pub(crate) struct Registration<T: 'static> {
    inner: *mut ibv_mr,
    owners: Option<(Arc<ProtectionDomain>, T)>,
}

// SAFETY: The MR is thread-safe and only the owner can deregister it.
unsafe impl<T: Send> Send for Registration<T> {}
unsafe impl<T: Sync> Sync for Registration<T> {}

impl<T> Drop for Registration<T> {
    fn drop(&mut self) {
        if self.owners.is_some()
            && let Err(error) = self.release()
        {
            tracing::error!(%error, "ibv_dereg_mr failed; retaining owned memory and PD");
        }
    }
}

impl<T> Registration<T> {
    /// # Safety
    /// `storage` must own the stable range until deregistration and permit
    /// the requested DMA accesses for its entire registered lifetime.
    unsafe fn register(
        pd: &Arc<ProtectionDomain>,
        storage: T,
        addr: *mut u8,
        bytes: usize,
        access: AccessFlags,
    ) -> Result<Self> {
        let inner =
            from_ptr(unsafe { ibv_reg_mr(pd.as_raw(), addr.cast(), bytes, access.bits() as i32) })?;
        Ok(Self {
            inner,
            owners: Some((pd.clone(), storage)),
        })
    }

    pub(crate) fn pd(&self) -> &Arc<ProtectionDomain> {
        &self.owners.as_ref().expect("live registration").0
    }

    pub(crate) fn storage(&self) -> &T {
        &self.owners.as_ref().expect("live registration").1
    }

    pub(crate) fn rkey(&self) -> u32 {
        unsafe { (*self.inner).rkey }
    }

    pub(crate) fn addr(&self) -> u64 {
        unsafe { (*self.inner).addr as u64 }
    }

    pub(crate) fn as_raw(&self) -> *mut ibv_mr {
        self.inner
    }

    pub(crate) fn quarantine(self) {
        quarantine(self);
    }

    fn release(&mut self) -> Result<T> {
        // Take both owners before the call so Drop cannot retry a failure.
        let owners = self.owners.take().expect("live registration");
        if let Err(error) = from_errno_code(unsafe { deregister_owned(self.inner) }) {
            Self {
                inner: self.inner,
                owners: Some(owners),
            }
            .quarantine();
            return Err(error.into());
        }
        Ok(owners.1)
    }

    pub(crate) fn deregister(mut self) -> Result<T> {
        self.release()
    }
}

impl Registration<Arc<[AtomicU32]>> {
    pub(crate) fn register_words(
        pd: &Arc<ProtectionDomain>,
        words: Arc<[AtomicU32]>,
    ) -> Result<Self> {
        let addr = words.as_ptr().cast_mut().cast();
        let bytes = std::mem::size_of_val(&*words);
        // SAFETY: The Arc retains the fixed slice (not its header). DMA only
        // reads these words and CPU updates use atomic stores.
        unsafe { Self::register(pd, words, addr, bytes, AccessFlags::REMOTE_READ) }
    }
}

/// An owned byte registration. Failed deregistration retains the allocation
/// and its protection domain rather than risk reuse.
pub struct OwnedMemoryRegion(Registration<Vec<u8>>);

impl OwnedMemoryRegion {
    pub(crate) fn register(
        pd: &Arc<ProtectionDomain>,
        mut buf: Vec<u8>,
        access: AccessFlags,
    ) -> Result<Self> {
        let addr = buf.as_mut_ptr();
        let bytes = buf.len();
        // SAFETY: Moving the Vec preserves its allocation. The wrapper never resizes it.
        unsafe { Registration::register(pd, buf, addr, bytes, access) }.map(Self)
    }

    pub(crate) fn pd(&self) -> &Arc<ProtectionDomain> {
        self.0.pd()
    }

    pub(crate) fn buffer(&self) -> &Vec<u8> {
        self.0.storage()
    }

    pub(crate) fn quarantine(self) {
        self.0.quarantine();
    }

    pub(crate) fn into_vec(self) -> Result<Vec<u8>> {
        self.0.deregister()
    }

    /// The local key.
    pub fn lkey(&self) -> u32 {
        unsafe { (*self.0.inner).lkey }
    }

    /// The remote key.
    pub fn rkey(&self) -> u32 {
        self.0.rkey()
    }

    /// The registered address as a u64 (for WR construction).
    pub fn addr(&self) -> u64 {
        self.0.addr()
    }

    /// Access the registered buffer.
    pub fn as_slice(&self) -> &[u8] {
        self.buffer()
    }

    /// Mutably access the registered buffer.
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.0.owners.as_mut().expect("live registration").1
    }

    /// Raw pointer (for advanced/FFI use).
    pub fn as_raw(&self) -> *mut ibv_mr {
        self.0.as_raw()
    }
}
