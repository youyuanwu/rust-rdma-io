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
    /// Capacity of each registered slot in bytes.
    pub buffer_size: usize,
    /// Number of disjoint slots in the registration.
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
    fn single(pd: &Arc<ProtectionDomain>, capacity: usize) -> Result<Arc<Self>> {
        Self::new(
            pd,
            PoolConfig {
                buffer_size: capacity,
                buffer_count: 1,
            },
        )
    }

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
    /// Register `capacity` bytes in `pd` for disjoint range leases.
    pub fn new(pd: &Arc<ProtectionDomain>, capacity: usize) -> Result<Self> {
        Ok(Self {
            storage: RegisteredStorage::single(pd, capacity)?,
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

/// Single-owner FIFO for streams that collect writes in posting order.
/// The cursor moves only on acquisition or return of the actual lease.
/// Dropping a detached lease never authorizes reuse of its bytes.
pub(in crate::v3) struct RegisteredBufRing {
    storage: Arc<RegisteredStorage>,
    space: RingSpace,
}

impl RegisteredBufRing {
    pub(in crate::v3) fn new(pd: &Arc<ProtectionDomain>, capacity: usize) -> Result<Self> {
        Ok(Self {
            storage: RegisteredStorage::single(pd, capacity)?,
            space: RingSpace::new(capacity),
        })
    }

    pub(in crate::v3) fn acquire(&mut self, range: Range<usize>) -> Result<RegisteredBuf> {
        self.space.reserve(&range)?;
        Ok(RegisteredBuf {
            storage: Storage::Pooled(PooledBuf {
                lease: Lease::Ring(range),
                storage: self.storage.clone(),
            }),
            len: 0,
        })
    }

    fn take_range(&self, buf: RegisteredBuf) -> Result<Range<usize>> {
        match &buf.storage {
            Storage::Pooled(PooledBuf {
                lease: Lease::Ring(range),
                storage,
            }) if Arc::ptr_eq(storage, &self.storage) => Ok(range.clone()),
            _ => Err(Error::ConnectionFault("foreign send ring lease")),
        }
    }

    pub(in crate::v3) fn complete(&mut self, buf: RegisteredBuf) -> Result<()> {
        self.space.complete(self.take_range(buf)?)
    }

    pub(in crate::v3) fn rollback(&mut self, buf: RegisteredBuf) -> Result<()> {
        self.space.rollback(self.take_range(buf)?)
    }
}

struct RingSpace {
    capacity: usize,
    head: usize,
    tail: usize,
    free: usize,
}

impl RingSpace {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            head: 0,
            tail: 0,
            free: capacity,
        }
    }

    fn next(&self, end: usize) -> usize {
        if end == self.capacity { 0 } else { end }
    }

    fn reserve(&mut self, range: &Range<usize>) -> Result<()> {
        if range.start != self.tail
            || range.is_empty()
            || range.end > self.capacity
            || range.len() > self.free
        {
            return Err(Error::ConnectionFault("invalid send ring reservation"));
        }
        self.tail = self.next(range.end);
        self.free -= range.len();
        Ok(())
    }

    fn complete(&mut self, range: Range<usize>) -> Result<()> {
        if range.start != self.head {
            return Err(Error::ConnectionFault("out-of-order send ring completion"));
        }
        self.head = self.next(range.end);
        self.free += range.len();
        Ok(())
    }

    fn rollback(&mut self, range: Range<usize>) -> Result<()> {
        if self.next(range.end) != self.tail {
            return Err(Error::ConnectionFault("out-of-order send ring rollback"));
        }
        self.tail = range.start;
        self.free += range.len();
        Ok(())
    }
}

enum Lease {
    Slot(Slot),
    Ring(Range<usize>),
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
            Lease::Range { range, .. } | Lease::Ring(range) => (range.start, range.len()),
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

    #[test]
    fn fifo_wrap_rejection_restores_only_the_unposted_suffix() {
        let mut space = RingSpace::new(9);
        space.reserve(&(0..4)).unwrap();
        space.reserve(&(4..7)).unwrap();
        space.complete(0..4).unwrap();
        space.reserve(&(7..9)).unwrap();
        space.reserve(&(0..4)).unwrap();
        assert!(space.reserve(&(4..5)).is_err());
        assert!(space.rollback(7..9).is_err());
        space.rollback(0..4).unwrap();
        space.rollback(7..9).unwrap();
        space.reserve(&(7..9)).unwrap();
        assert!(space.reserve(&(0..5)).is_err());
        space.reserve(&(0..4)).unwrap();
        space.complete(4..7).unwrap();
        space.complete(7..9).unwrap();
        space.complete(0..4).unwrap();
        assert_eq!(space.free, 9);
    }

    #[test]
    fn fifo_never_reuses_a_live_prefix_or_skips_a_tail() {
        let mut space = RingSpace::new(8);
        assert!(space.reserve(&(0..0)).is_err());
        assert!(space.reserve(&(0..9)).is_err());
        space.reserve(&(0..3)).unwrap();
        assert!(space.reserve(&(2..4)).is_err());
        assert!(space.reserve(&(4..6)).is_err());
        space.reserve(&(3..8)).unwrap();
        assert!(space.complete(3..8).is_err());
        assert!(space.reserve(&(0..1)).is_err());
        space.complete(0..3).unwrap();
        space.reserve(&(0..3)).unwrap();
        assert!(space.reserve(&(3..4)).is_err());
    }

    #[test_log::test]
    fn fifo_requires_its_own_lease_and_keeps_unreturned_bytes_reserved() {
        use crate::v3::RdmaBufMut;

        let ctx = require_rdma_device!();
        let pd = ctx.alloc_pd().unwrap();
        let mut ring = RegisteredBufRing::new(&pd, 8).unwrap();
        let mut other = RegisteredBufRing::new(&pd, 8).unwrap();
        let first = ring.acquire(0..3).unwrap();
        let mut last = ring.acquire(3..8).unwrap();
        last.as_mut_slice().fill(9);
        assert!(ring.complete(other.acquire(0..3).unwrap()).is_err());
        assert!(ring.acquire(0..3).is_err());
        ring.complete(first).unwrap();
        let retry = ring.acquire(0..3).unwrap();
        ring.rollback(retry).unwrap();
        let mut next = ring.acquire(0..3).unwrap();
        next.as_mut_slice().fill(7);
        assert!(ring.acquire(3..4).is_err());
        drop(ring);
        assert_eq!(last.as_mut_slice(), &[9; 5]);
        assert_eq!(next.as_mut_slice(), &[7; 3]);
    }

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
