//! Dedicated direct-MR exports and peer-supplied descriptors.

use std::sync::Arc;

use crate::mr::{AccessFlags, OwnedMemoryRegion};
use crate::pd::ProtectionDomain;
use crate::{Error, Result};

/// Operations the peer may perform on an exported region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteAccess {
    Read,
    Write,
    ReadWrite,
}

impl RemoteAccess {
    fn flags(self) -> AccessFlags {
        let write = AccessFlags::LOCAL_WRITE | AccessFlags::REMOTE_WRITE;
        match self {
            Self::Read => AccessFlags::REMOTE_READ,
            Self::Write => write,
            Self::ReadWrite => AccessFlags::REMOTE_READ | write,
        }
    }
}

/// A peer's description of a nonempty byte range. Copying this value does
/// not extend the registration lifetime or authenticate the peer's claims.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoteRegion {
    addr: u64,
    rkey: u32,
    capacity: usize,
    access: RemoteAccess,
}

impl RemoteRegion {
    /// Decode peer metadata using the permissions agreed by the protocol.
    pub fn new(addr: u64, rkey: u32, capacity: usize, access: RemoteAccess) -> Result<Self> {
        if capacity == 0 || addr.checked_add(capacity as u64).is_none() {
            return Err(Error::InvalidArg("invalid remote address range".into()));
        }
        Ok(Self {
            addr,
            rkey,
            capacity,
            access,
        })
    }

    pub fn addr(self) -> u64 {
        self.addr
    }

    pub fn rkey(self) -> u32 {
        self.rkey
    }

    pub fn capacity(self) -> usize {
        self.capacity
    }

    pub fn access(self) -> RemoteAccess {
        self.access
    }

    /// Check a transfer against the advertised rights and bounds, not the
    /// current state of the peer's registration.
    pub fn checked_addr(self, offset: usize, len: usize, access: RemoteAccess) -> Result<u64> {
        if self.access != RemoteAccess::ReadWrite && self.access != access {
            return Err(Error::InvalidArg("remote access not permitted".into()));
        }
        if offset > self.capacity || len > self.capacity - offset {
            return Err(Error::InvalidArg("transfer exceeds remote region".into()));
        }
        Ok(self.addr + offset as u64)
    }
}

/// Exclusive owner of a dedicated registration created by [`super::QueuePair::export`].
///
/// No local slices or I/O buffers are available while exported. Dropping
/// without proof of peer quiescence leaves the key, allocation and PD live
/// until process exit, even if the connection or driver has already stopped.
#[must_use = "dropping an export without reclaiming it quarantines the registration"]
pub struct ExportedRegion {
    mr: Option<OwnedMemoryRegion>,
    descriptor: RemoteRegion,
}

impl ExportedRegion {
    pub(super) fn register(
        pd: &Arc<ProtectionDomain>,
        bytes: Vec<u8>,
        access: RemoteAccess,
    ) -> Result<Self> {
        let capacity = bytes.len();
        if capacity == 0 {
            return Err(Error::InvalidArg(
                "cannot export an empty allocation".into(),
            ));
        }
        let mr = pd.reg_mr_owned(bytes, access.flags())?;
        let descriptor = RemoteRegion::new(mr.addr(), mr.rkey(), capacity, access)?;
        Ok(Self {
            mr: Some(mr),
            descriptor,
        })
    }

    /// Share only with the intended peer, for the agreed access period.
    pub fn descriptor(&self) -> RemoteRegion {
        self.descriptor
    }

    /// Deregister the key and return the original allocation without copying.
    /// Failure retains the allocation and PD rather than exposing the bytes.
    ///
    /// # Safety
    /// The caller must establish that all earlier accesses have finished and
    /// no further accesses can be issued through any QP in the PD, including
    /// via stale descriptor copies. A local completion, timeout, disconnect
    /// or QP destruction alone does not establish this.
    pub unsafe fn reclaim_after_quiescence(mut self) -> Result<Vec<u8>> {
        self.mr.take().expect("live export").into_vec()
    }
}

impl Drop for ExportedRegion {
    fn drop(&mut self) {
        if let Some(mr) = self.mr.take() {
            std::mem::forget(mr);
            tracing::error!("quarantined remote export without proof of peer quiescence");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::RemoteAccess::*;
    use super::*;

    #[test]
    fn remote_ranges_cannot_wrap_or_exceed_the_advertised_extent() {
        assert!(RemoteRegion::new(0, 1, 0, Read).is_err());
        assert!(RemoteRegion::new(u64::MAX - 3, 1, 4, Write).is_err());
        let region = RemoteRegion::new(u64::MAX - 4, 1, 4, ReadWrite).unwrap();
        assert_eq!(region.checked_addr(1, 3, Read).unwrap(), u64::MAX - 3);
        assert_eq!(region.checked_addr(4, 0, Write).unwrap(), u64::MAX);
        for (offset, len) in [(4, 1), (5, 0), (usize::MAX, 2), (1, usize::MAX)] {
            assert!(region.checked_addr(offset, len, Write).is_err());
        }
    }

    #[test]
    fn descriptors_reject_unadvertised_access() {
        for (allowed, denied) in [(Read, Write), (Write, Read)] {
            let region = RemoteRegion::new(0, 0, 8, allowed).unwrap();
            assert_eq!(region.checked_addr(0, 8, allowed).unwrap(), 0);
            assert!(region.checked_addr(0, 8, denied).is_err());
            assert!(region.checked_addr(0, 0, ReadWrite).is_err());
        }
    }
}
