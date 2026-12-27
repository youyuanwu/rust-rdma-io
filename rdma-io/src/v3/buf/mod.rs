//! Owned local buffers for two-sided and one-sided operations.

use std::slice::SliceIndex;
use std::sync::Arc;

use crate::mr::{AccessFlags, OwnedMemoryRegion};
use crate::pd::ProtectionDomain;
use crate::{Error, Result};

mod pool;
mod slots;

use pool::PooledBuf;
pub(super) use pool::RegisteredBufRing;
pub use pool::{PoolConfig, RegisteredBufPool, RegisteredBufRanges};

mod private {
    use super::OwnedMemoryRegion;

    pub struct Registration<'a>(pub(super) &'a OwnedMemoryRegion);

    pub trait Sealed {
        fn registration(&self) -> Registration<'_>;
    }
}

pub(super) fn context(buf: &impl RdmaBuf) -> &crate::device::Context {
    buf.registration().0.pd().context()
}

pub(super) fn local_key(buf: &impl RdmaBuf, pd: &ProtectionDomain) -> Result<u32> {
    let mr = buf.registration().0;
    if mr.pd().as_raw() != pd.as_raw() {
        return Err(Error::InvalidArg(
            "buffer and QP belong to different protection domains".into(),
        ));
    }
    Ok(mr.lkey())
}

/// A registered buffer with a readable payload. Only v3 can implement this trait.
pub trait RdmaBuf: private::Sealed + Send {
    /// Bytes to send or write, excluding unused storage.
    fn as_slice(&self) -> &[u8];

    /// Payload length in bytes.
    fn len(&self) -> usize {
        self.as_slice().len()
    }

    /// Whether the payload is empty.
    fn is_empty(&self) -> bool {
        self.as_slice().is_empty()
    }
}

/// An exclusive RECV, READ or atomic destination. All storage is initialized.
pub trait RdmaBufMut: RdmaBuf {
    /// Maximum payload length in bytes.
    fn capacity(&self) -> usize;

    /// Access the entire writable range without changing the payload length.
    fn as_mut_slice(&mut self) -> &mut [u8];

    /// Select a payload prefix. An excessive length leaves the buffer unchanged.
    fn set_len(&mut self, len: usize) -> Result<()>;
}

fn check_len(len: usize, capacity: usize) -> Result<()> {
    if len > capacity {
        return Err(Error::InvalidArg(format!(
            "payload length {len} exceeds buffer capacity {capacity}"
        )));
    }
    Ok(())
}

enum Storage {
    Owned(OwnedMemoryRegion),
    Pooled(PooledBuf),
}

/// An exclusive lease on a slot, a range or a directly registered allocation.
pub struct RegisteredBuf {
    storage: Storage,
    len: usize,
}

impl RegisteredBuf {
    /// Register an owned payload for local I/O. Its length, not the vector's
    /// spare capacity, determines both the initial payload and writable size.
    pub fn register(pd: &Arc<ProtectionDomain>, bytes: Vec<u8>) -> Result<Self> {
        let len = bytes.len();
        if len == 0 {
            return Err(Error::InvalidArg(
                "cannot register an empty allocation".into(),
            ));
        }
        let mr = pd.reg_mr_owned(bytes, AccessFlags::LOCAL_WRITE)?;
        Ok(Self {
            storage: Storage::Owned(mr),
            len,
        })
    }

    fn bytes(&self) -> &[u8] {
        match &self.storage {
            Storage::Owned(mr) => mr.as_slice(),
            Storage::Pooled(slot) => slot.bytes(),
        }
    }

    /// Move the lease into a view of the given writable range. The entire
    /// selected range is initially the payload, even on an empty pool lease.
    ///
    /// # Panics
    /// Panics for invalid bounds, just like indexing a byte slice.
    pub fn slice(self, range: impl SliceIndex<[u8], Output = [u8]>) -> RegisteredSlice {
        let bytes = self.bytes();
        let view = &bytes[range];
        let start = view.as_ptr().addr() - bytes.as_ptr().addr();
        let len = view.len();
        RegisteredSlice {
            buf: self,
            start,
            capacity: len,
            len,
        }
    }
}

impl private::Sealed for RegisteredBuf {
    fn registration(&self) -> private::Registration<'_> {
        private::Registration(match &self.storage {
            Storage::Owned(mr) => mr,
            Storage::Pooled(slot) => slot.region(),
        })
    }
}

impl RdmaBuf for RegisteredBuf {
    fn as_slice(&self) -> &[u8] {
        &self.bytes()[..self.len]
    }
}

/// A received message. Only the received payload is readable. Dropping this
/// lease makes the slot available for reposting, including after a SEND.
pub struct ReceivedBuf {
    pub(super) buf: RegisteredBuf,
    pub(super) imm: Option<u32>,
}

impl ReceivedBuf {
    /// Raw immediate data, if the sender supplied it.
    pub fn imm(&self) -> Option<u32> {
        self.imm
    }
}

impl private::Sealed for ReceivedBuf {
    fn registration(&self) -> private::Registration<'_> {
        private::Sealed::registration(&self.buf)
    }
}

impl RdmaBuf for ReceivedBuf {
    fn as_slice(&self) -> &[u8] {
        self.buf.as_slice()
    }
}

impl RdmaBufMut for RegisteredBuf {
    fn capacity(&self) -> usize {
        self.bytes().len()
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        match &mut self.storage {
            Storage::Owned(mr) => mr.as_mut_slice(),
            Storage::Pooled(slot) => slot.bytes_mut(),
        }
    }

    fn set_len(&mut self, len: usize) -> Result<()> {
        check_len(len, self.capacity())?;
        self.len = len;
        Ok(())
    }
}

/// An owned, bounded view of a registered buffer, with its own payload length.
pub struct RegisteredSlice {
    buf: RegisteredBuf,
    start: usize,
    capacity: usize,
    len: usize,
}

impl RegisteredSlice {
    /// Recover the original lease and payload length, including any byte edits.
    pub fn into_inner(self) -> RegisteredBuf {
        self.buf
    }
}

impl private::Sealed for RegisteredSlice {
    fn registration(&self) -> private::Registration<'_> {
        self.buf.registration()
    }
}

impl RdmaBuf for RegisteredSlice {
    fn as_slice(&self) -> &[u8] {
        &self.buf.bytes()[self.start..self.start + self.len]
    }
}

impl RdmaBufMut for RegisteredSlice {
    fn capacity(&self) -> usize {
        self.capacity
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.buf.as_mut_slice()[self.start..self.start + self.capacity]
    }

    fn set_len(&mut self, len: usize) -> Result<()> {
        check_len(len, self.capacity)?;
        self.len = len;
        Ok(())
    }
}
