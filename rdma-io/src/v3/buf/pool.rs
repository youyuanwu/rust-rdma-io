use std::ops::Range;
use std::sync::{Arc, Mutex};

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
// to disjoint ranges held by exclusive slot or range leases.
unsafe impl Send for RegisteredStorage {}
unsafe impl Sync for RegisteredStorage {}

impl RegisteredStorage {
    fn new(pd: &Arc<ProtectionDomain>, config: PoolConfig) -> Result<Arc<Self>> {
        let size = config.allocation_size()?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(size)
            .map_err(|err| Error::InvalidArg(format!("cannot allocate buffer pool: {err}")))?;
        bytes.resize(size, 0);
        let mut mr = pd.reg_mr_owned(bytes, AccessFlags::LOCAL_WRITE)?;
        let base = mr.as_mut_slice().as_mut_ptr();
        Ok(Arc::new(Self {
            mr,
            base,
            size: config.buffer_size,
        }))
    }
}

/// A cloneable pool of exclusive local buffers sharing one registration.
#[derive(Clone)]
pub struct RegisteredBufPool {
    slots: SlotPool,
    storage: Arc<RegisteredStorage>,
}

impl RegisteredBufPool {
    /// Register zero-initialized storage once, without granting remote access.
    pub fn new(pd: &Arc<ProtectionDomain>, config: PoolConfig) -> Result<Self> {
        Ok(Self {
            storage: RegisteredStorage::new(pd, config)?,
            slots: SlotPool::new(config.buffer_count),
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
                lease: Lease::Slot(slot),
                storage: self.storage.clone(),
            }),
            len: 0,
        }
    }
}

/// One local registration with exclusive, variable-size range leases.
/// Intended for short pipelines of disjoint in-flight operations.
pub struct RegisteredBufRanges {
    storage: Arc<RegisteredStorage>,
    live: Arc<Mutex<Vec<Range<usize>>>>,
}

impl RegisteredBufRanges {
    pub fn new(pd: &Arc<ProtectionDomain>, capacity: usize) -> Result<Self> {
        let config = PoolConfig {
            buffer_size: capacity,
            buffer_count: 1,
        };
        Ok(Self {
            storage: RegisteredStorage::new(pd, config)?,
            live: Arc::default(),
        })
    }

    /// Lease initialized storage with zero payload length. Overlapping live
    /// ranges return [`Error::WouldBlock`]. Empty ranges need no reservation.
    pub fn try_acquire(&self, range: Range<usize>) -> Result<RegisteredBuf> {
        if range.start > range.end || range.end > self.storage.size {
            return Err(Error::InvalidArg("invalid registered buffer range".into()));
        }
        if !range.is_empty() {
            let mut live = self.live.lock().unwrap();
            if live
                .iter()
                .any(|r| r.start < range.end && range.start < r.end)
            {
                return Err(Error::WouldBlock);
            }
            live.push(range.clone());
        }
        Ok(RegisteredBuf {
            storage: Storage::Pooled(PooledBuf {
                lease: Lease::Range {
                    range,
                    live: self.live.clone(),
                },
                storage: self.storage.clone(),
            }),
            len: 0,
        })
    }
}

enum Lease {
    Slot(Slot),
    Range {
        range: Range<usize>,
        live: Arc<Mutex<Vec<Range<usize>>>>,
    },
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Self::Range { range, live } = self
            && range.start != range.end
        {
            let mut live = live.lock().unwrap();
            let index = live.iter().position(|r| r == range).expect("live lease");
            live.swap_remove(index);
        }
    }
}

pub(super) struct PooledBuf {
    lease: Lease,
    storage: Arc<RegisteredStorage>,
}

impl PooledBuf {
    pub(super) fn region(&self) -> &OwnedMemoryRegion {
        &self.storage.mr
    }

    fn parts(&self) -> (*mut u8, usize) {
        let (offset, len) = match &self.lease {
            Lease::Slot(slot) => (slot.index() * self.storage.size, self.storage.size),
            Lease::Range { range, .. } => (range.start, range.len()),
        };
        (self.storage.base.wrapping_add(offset), len)
    }

    pub(super) fn bytes(&self) -> &[u8] {
        let (ptr, len) = self.parts();
        // SAFETY: construction validates the allocation size; the lease owns
        // this initialized range and keeps its registration alive.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    }

    pub(super) fn bytes_mut(&mut self) -> &mut [u8] {
        let (ptr, len) = self.parts();
        // SAFETY: the exclusive lease and &mut self exclude other accesses
        // to this range. Other live leases cover disjoint ranges.
        unsafe { std::slice::from_raw_parts_mut(ptr, len) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test_log::test]
    fn disjoint_leases_survive_out_of_order_release_and_pool_drop() {
        use crate::v3::RdmaBufMut;

        let ctx = require_rdma_device!();
        let ranges = RegisteredBufRanges::new(&ctx.alloc_pd().unwrap(), 8).unwrap();
        let mut a = ranges.try_acquire(0..3).unwrap();
        let b = ranges.try_acquire(3..8).unwrap();
        a.as_mut_slice().fill(42);
        assert!(matches!(ranges.try_acquire(2..4), Err(Error::WouldBlock)));
        assert!(matches!(
            ranges.try_acquire(8..9),
            Err(Error::InvalidArg(_))
        ));
        drop(b);
        let mut c = ranges.try_acquire(3..7).unwrap();
        drop(ranges);
        c.as_mut_slice().fill(7);
        assert_eq!(a.as_mut_slice(), &[42; 3]);
    }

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
