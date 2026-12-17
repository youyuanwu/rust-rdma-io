use std::sync::Arc;

use super::slots::{Slot, SlotPool};
use super::{RegisteredBuf, Storage};
use crate::mr::{AccessFlags, OwnedMemoryRegion};
use crate::pd::ProtectionDomain;
use crate::{Error, Result};

/// Dimensions of one local memory registration split into equal-sized slots.
#[derive(Clone, Copy, Debug)]
pub struct PoolConfig {
    pub buffer_size: usize,
    pub buffer_count: usize,
}

impl PoolConfig {
    fn allocation_size(self) -> Result<usize> {
        self.buffer_size
            .checked_mul(self.buffer_count)
            .filter(|&size| size != 0 && size <= isize::MAX as usize)
            .ok_or_else(|| Error::InvalidArg(format!("invalid buffer pool dimensions: {self:?}")))
    }
}

struct RegisteredStorage {
    mr: OwnedMemoryRegion,
    base: *mut u8,
    size: usize,
}

// SAFETY: base points into the fixed Vec owned by mr. Access is restricted
// to disjoint ranges held by exclusive leases from the same slot pool.
unsafe impl Send for RegisteredStorage {}
unsafe impl Sync for RegisteredStorage {}

/// A cloneable pool of exclusive local buffers sharing one registration.
#[derive(Clone)]
pub struct RegisteredBufPool {
    slots: SlotPool,
    storage: Arc<RegisteredStorage>,
}

impl RegisteredBufPool {
    /// Register zero-initialized storage once, without granting remote access.
    pub fn new(pd: &Arc<ProtectionDomain>, config: PoolConfig) -> Result<Self> {
        let size = config.allocation_size()?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(size)
            .map_err(|err| Error::InvalidArg(format!("cannot allocate buffer pool: {err}")))?;
        bytes.resize(size, 0);
        let mut mr = pd.reg_mr_owned(bytes, AccessFlags::LOCAL_WRITE)?;
        let base = mr._buf.as_mut_ptr();
        Ok(Self {
            slots: SlotPool::new(config.buffer_count),
            storage: Arc::new(RegisteredStorage {
                mr,
                base,
                size: config.buffer_size,
            }),
        })
    }

    /// Snapshot of the number of available leases.
    pub fn available(&self) -> usize {
        self.slots.available()
    }

    /// Wait for an empty lease. Reused storage is not cleared between leases.
    pub async fn acquire(&self) -> Result<RegisteredBuf> {
        Ok(self.lease(self.slots.acquire().await))
    }

    /// Return immediately with a lease or [`Error::WouldBlock`] if the pool
    /// is exhausted or another thread is updating the free list.
    pub fn try_acquire(&self) -> Result<RegisteredBuf> {
        Ok(self.lease(self.slots.try_acquire()?))
    }

    fn lease(&self, slot: Slot) -> RegisteredBuf {
        RegisteredBuf {
            storage: Storage::Pooled(PooledBuf {
                slot,
                storage: self.storage.clone(),
            }),
            len: 0,
        }
    }
}

pub(super) struct PooledBuf {
    slot: Slot,
    storage: Arc<RegisteredStorage>,
}

impl PooledBuf {
    pub(super) fn region(&self) -> &OwnedMemoryRegion {
        &self.storage.mr
    }

    fn ptr(&self) -> *mut u8 {
        self.storage
            .base
            .wrapping_add(self.slot.index() * self.storage.size)
    }

    pub(super) fn bytes(&self) -> &[u8] {
        // SAFETY: construction validates the allocation size; the lease owns
        // this initialized range and keeps its registration alive.
        unsafe { std::slice::from_raw_parts(self.ptr(), self.storage.size) }
    }

    pub(super) fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: the exclusive slot and &mut self exclude other accesses
        // to this range. Other live slots cover disjoint ranges.
        unsafe { std::slice::from_raw_parts_mut(self.ptr(), self.storage.size) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_invalid_dimensions_before_registration() {
        for (buffer_size, buffer_count) in [(0, 1), (1, 0), (usize::MAX, 1), (usize::MAX, 2)] {
            let config = PoolConfig {
                buffer_size,
                buffer_count,
            };
            assert!(matches!(
                config.allocation_size(),
                Err(Error::InvalidArg(_))
            ));
        }
    }
}
