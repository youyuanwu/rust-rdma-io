//! Dedicated direct-MR exports and peer-supplied descriptors.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use super::driver::Endpoint;
use super::qp::Lifecycle;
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

/// Staged bytes with no remote access. Dropping them needs no peer handshake.
#[must_use = "call publish to grant remote access"]
pub struct PreparedExport {
    pub(super) endpoint: Weak<Endpoint>,
    pub(super) bytes: Vec<u8>,
    pub(super) access: RemoteAccess,
}

impl PreparedExport {
    /// Cancel preparation and recover the original allocation.
    pub fn into_inner(self) -> Vec<u8> {
        self.bytes
    }

    /// Register the allocation and transfer ownership to this QP's export
    /// registry before the key can escape. Treat it as published from now on,
    /// even if sending the descriptor is subsequently cancelled.
    pub fn publish(self) -> Result<ExportedRegion> {
        let endpoint = self
            .endpoint
            .upgrade()
            .ok_or(Error::ConnectionFault("QP retired"))?;
        endpoint.check_export_open()?;
        endpoint.life.publish(&endpoint.pd, self.bytes, self.access)
    }
}

/// Local identifier for matching a protocol release to a particular grant.
/// Unlike a hardware key, an ID is never reused within this process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ExportId(u64);

#[derive(Default)]
pub(super) struct Exports(Mutex<HashMap<ExportId, OwnedMemoryRegion>>);

impl Lifecycle {
    fn publish(
        self: &Arc<Self>,
        pd: &Arc<ProtectionDomain>,
        bytes: Vec<u8>,
        access: RemoteAccess,
    ) -> Result<ExportedRegion> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let capacity = bytes.len();
        let mr = pd.reg_mr_owned(bytes, access.flags())?;
        let descriptor = RemoteRegion::new(mr.addr(), mr.rkey(), capacity, access)?;
        let id = ExportId(
            NEXT_ID
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .map_err(|_| Error::ConnectionFault("export IDs exhausted"))?,
        );
        let mut exports = self.exports.0.lock().unwrap();
        if self.request.load(Ordering::Acquire) != super::driver::RUNNING {
            return Err(Error::ConnectionFault("QP closing during publication"));
        }
        exports.insert(id, mr);
        Ok(ExportedRegion {
            life: self.clone(),
            id,
            descriptor,
        })
    }
}

impl Exports {
    pub(super) fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    pub(super) unsafe fn reclaim(&self, id: ExportId) -> Result<Vec<u8>> {
        let mr = self
            .0
            .lock()
            .unwrap()
            .remove(&id)
            .ok_or_else(|| Error::InvalidArg("unknown or already released export".into()))?;
        // Deregistration can block. Never hold the registry lock across verbs.
        mr.into_vec()
    }
}

impl Drop for Exports {
    fn drop(&mut self) {
        let exports = self.0.get_mut().unwrap_or_else(|err| err.into_inner());
        let count = exports.len();
        if count != 0 {
            for (_, mr) in exports.drain() {
                mr.quarantine();
            }
            tracing::error!(
                count,
                "quarantined exports without proof of peer quiescence"
            );
        }
    }
}

/// Receipt for a published registration. The driver and application QP
/// share its registry. Drop detaches this receipt, not the registration.
#[must_use = "retain the receipt or record its ID for the release handshake"]
pub struct ExportedRegion {
    life: Arc<Lifecycle>,
    id: ExportId,
    descriptor: RemoteRegion,
}

impl ExportedRegion {
    /// Record this local ID before sharing the descriptor so the protocol can
    /// finish release through [`super::QueuePair::reclaim_export_after_quiescence`].
    pub fn id(&self) -> ExportId {
        self.id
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
    pub unsafe fn reclaim_after_quiescence(self) -> Result<Vec<u8>> {
        // SAFETY: the caller guarantees quiescence for this grant.
        unsafe { self.life.exports.reclaim(self.id) }
    }
}

#[cfg(test)]
mod tests {
    use super::RemoteAccess::*;
    use super::*;

    #[test_log::test]
    fn unresolved_and_failed_exports_retain_the_registration_without_retry() {
        use crate::mr::release_test::fail_release;

        let ctx = require_rdma_device!();
        for reclaim in [false, true] {
            let pd = ctx.alloc_pd().unwrap();
            let weak = Arc::downgrade(&pd);
            let life = Arc::new(Lifecycle::new());
            let export = life.publish(&pd, b"held".to_vec(), Write).unwrap();
            let descriptor = export.descriptor();
            let raw = life.exports.0.lock().unwrap()[&export.id()].as_raw();
            drop(pd);
            let (attempts, mr) = fail_release(raw, || {
                if reclaim {
                    // SAFETY: no QP was created and no descriptor was shared.
                    let Err(Error::Verbs(error)) = (unsafe { export.reclaim_after_quiescence() })
                    else {
                        panic!("failed deregistration must not return the allocation");
                    };
                    assert_eq!(error.raw_os_error(), Some(libc::EBUSY));
                } else {
                    drop(export);
                    assert_eq!(life.exports.len(), 1);
                }
                drop(life);
            });
            assert_eq!(attempts, usize::from(reclaim));
            assert_eq!(mr.as_raw(), raw);
            assert_eq!(mr.as_slice().as_ptr() as u64, descriptor.addr());
            assert_eq!(mr.as_slice(), b"held");
            assert!(weak.upgrade().is_some());
            drop(mr);
            assert!(weak.upgrade().is_none());
        }
    }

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
