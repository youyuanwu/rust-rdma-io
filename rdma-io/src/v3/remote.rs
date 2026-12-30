//! Dedicated direct-MR exports and peer-supplied descriptors.
//!
//! The Linux provider must stop inbound access when the dedicated QP is
//! retired and release DMA references before successful deregistration.
//! Verbs state queries alone cannot prove either property.

use std::collections::HashMap;
use std::mem::size_of_val;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use futures::channel::oneshot;
use futures::future::{FutureExt, Shared};

use super::SharedRegisteredMemory;
use super::cm::VerbsQp;
use super::driver::Endpoint;
use super::qp::Lifecycle;
use crate::mr::{AccessFlags, OwnedMemoryRegion, Registration};
use crate::pd::ProtectionDomain;
use crate::wr::QpState;
use crate::{Error, Result};

fn terminal_state(pd: &ProtectionDomain) -> Result<QpState> {
    use rdma_io_sys::{IBV_TRANSPORT_IB, IBV_TRANSPORT_IWARP};
    match pd.context().transport_type() {
        Some(IBV_TRANSPORT_IB) => Ok(QpState::Reset),
        Some(IBV_TRANSPORT_IWARP) => Ok(QpState::Err),
        _ => Err(Error::InvalidArg(
            "unsupported remote access transport".into(),
        )),
    }
}

/// Dropped after the last owner destroys the CM QP, not just when the
/// driver removes its completion route. Keep the registry alive until then.
pub(super) struct RetiredQp(Arc<Lifecycle>);

impl Drop for RetiredQp {
    fn drop(&mut self) {
        self.0.exports.finish(true);
    }
}

/// Operations the peer may perform on an exported region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteAccess {
    /// Allow remote READ operations.
    Read,
    /// Allow remote WRITE operations.
    Write,
    /// Allow both remote READ and WRITE operations.
    ReadWrite,
    /// Compare-and-swap and fetch-and-add only, not ordinary READ or WRITE.
    Atomic,
}

impl RemoteAccess {
    fn flags(self) -> AccessFlags {
        let write = AccessFlags::LOCAL_WRITE | AccessFlags::REMOTE_WRITE;
        match self {
            Self::Read => AccessFlags::REMOTE_READ,
            Self::Write => write,
            Self::ReadWrite => AccessFlags::REMOTE_READ | write,
            Self::Atomic => AccessFlags::LOCAL_WRITE | AccessFlags::REMOTE_ATOMIC,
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

    /// Peer-advertised base address, not a local pointer.
    pub fn addr(self) -> u64 {
        self.addr
    }

    /// Remote key to use when posting operations against the registration.
    pub fn rkey(self) -> u32 {
        self.rkey
    }

    /// Length of the advertised range in bytes.
    pub fn capacity(self) -> usize {
        self.capacity
    }

    /// Permissions declared by the peer's protocol.
    pub fn access(self) -> RemoteAccess {
        self.access
    }

    /// Check a transfer against the advertised rights and bounds, not the
    /// current state of the peer's registration.
    pub fn checked_addr(self, offset: usize, len: usize, access: RemoteAccess) -> Result<u64> {
        if self.access != access
            && !matches!(
                (self.access, access),
                (
                    RemoteAccess::ReadWrite,
                    RemoteAccess::Read | RemoteAccess::Write
                )
            )
        {
            return Err(Error::InvalidArg("remote access not permitted".into()));
        }
        if offset > self.capacity || len > self.capacity - offset {
            return Err(Error::InvalidArg("transfer exceeds remote region".into()));
        }
        let addr = self.addr + offset as u64;
        if access == RemoteAccess::Atomic && (len != 8 || !addr.is_multiple_of(8)) {
            return Err(Error::InvalidArg(
                "atomics require an aligned 8-byte remote word".into(),
            ));
        }
        Ok(addr)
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
    /// On iWARP, READ-capable grants must be smaller than one system page.
    pub fn publish(self) -> Result<ExportedRegion> {
        let endpoint = self
            .endpoint
            .upgrade()
            .ok_or(Error::ConnectionFault("QP retired"))?;
        endpoint.check_export_open()?;
        check_export(&endpoint.pd, self.bytes.len(), self.access)?;
        endpoint.life.publish(&endpoint.pd, self.bytes, self.access)
    }
}

fn check_export(pd: &ProtectionDomain, bytes: usize, access: RemoteAccess) -> Result<()> {
    terminal_state(pd)?;
    // TCP may retain pages of large READ responses for retransmission
    // after QP teardown. Write-only grants never supply a READ response.
    if access != RemoteAccess::Write
        && pd.context().transport_type() == Some(rdma_io_sys::IBV_TRANSPORT_IWARP)
    {
        // SAFETY: sysconf takes no pointers and reads a process-wide limit.
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if page_size <= 0 || bytes >= page_size as usize {
            return Err(Error::InvalidArg(
                "iWARP remote READ exports require a known, sub-page size".into(),
            ));
        }
    }
    Ok(())
}

/// Local identifier for matching a protocol release to a particular grant.
/// Unlike a hardware key, an ID is never reused within this process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ExportId(u64);

/// Unpublished, aligned native-endian words registered for remote READ only.
/// Pass ownership to [`super::QueuePair::publish_words`] to expose a descriptor.
pub struct RegisteredWords(Registration<Arc<[AtomicU32]>>);

impl RegisteredWords {
    /// Copy a nonempty slice into one fixed-size registration. On iWARP the
    /// total byte length must be smaller than one system page.
    pub fn register(pd: &Arc<ProtectionDomain>, initial: &[u32]) -> Result<Self> {
        if initial.is_empty() {
            return Err(Error::InvalidArg("cannot register zero words".into()));
        }
        let bytes = size_of_val(initial);
        check_export(pd, bytes, RemoteAccess::Read)?;
        let words: Arc<[AtomicU32]> = initial.iter().copied().map(AtomicU32::new).collect();
        Registration::register_words(pd, words).map(Self)
    }
}

/// Aligned, native-endian words readable by the peer. Atomic CPU stores
/// do not guarantee untorn RDMA READs: that requires a coherent platform
/// and a provider that samples an aligned four-byte word as a unit. A
/// multi-word READ is not an atomic snapshot.
#[must_use = "retain the receipt for publication or record its ID for release"]
pub struct ExportedWords {
    life: Arc<Lifecycle>,
    id: ExportId,
    descriptor: RemoteRegion,
    words: Arc<[AtomicU32]>,
}

impl ExportedWords {
    /// Identifier for reclaiming this word registration through its queue pair.
    pub fn id(&self) -> ExportId {
        self.id
    }

    /// Descriptor the peer can use to read the published words.
    pub fn descriptor(&self) -> RemoteRegion {
        self.descriptor
    }

    /// Release-store one word by index, not byte offset. After reclamation
    /// this only updates private memory.
    pub fn store(&self, index: usize, value: u32) -> Result<()> {
        let word = self
            .words
            .get(index)
            .ok_or_else(|| Error::InvalidArg("published word index out of bounds".into()))?;
        word.store(value, Ordering::Release);
        Ok(())
    }

    /// Await retirement after close or abort, then deregister exactly once.
    pub async fn reclaim(&self) -> Result<()> {
        self.life.reclaim_words(self.id).await
    }
}

#[derive(Default)]
struct Grants {
    owned: HashMap<ExportId, OwnedMemoryRegion>,
    shared: HashMap<ExportId, Arc<SharedRegisteredMemory>>,
    words: HashMap<ExportId, Registration<Arc<[AtomicU32]>>>,
    sender: Option<oneshot::Sender<bool>>,
    retired: bool,
}

pub(super) struct Exports {
    grants: Mutex<Grants>,
    drained: Shared<oneshot::Receiver<bool>>,
}

impl Default for Exports {
    fn default() -> Self {
        let (sender, receiver) = oneshot::channel();
        Self {
            grants: Mutex::new(Grants {
                sender: Some(sender),
                ..Default::default()
            }),
            drained: receiver.shared(),
        }
    }
}

impl Lifecycle {
    pub(super) fn publish_words(
        self: &Arc<Self>,
        pd: &Arc<ProtectionDomain>,
        RegisteredWords(registration): RegisteredWords,
    ) -> Result<ExportedWords> {
        if !Arc::ptr_eq(pd, registration.pd()) {
            return Err(Error::InvalidArg(
                "word registration belongs to another PD".into(),
            ));
        }
        let words = registration.storage().clone();
        let descriptor = RemoteRegion::new(
            registration.addr(),
            registration.rkey(),
            size_of_val(&*words),
            RemoteAccess::Read,
        )?;
        let id = self.insert(|grants, id| {
            grants.words.insert(id, registration);
        })?;
        Ok(ExportedWords {
            life: self.clone(),
            id,
            descriptor,
            words,
        })
    }

    pub(super) async fn reclaim_words(&self, id: ExportId) -> Result<()> {
        self.wait_for_drain(id, |grants| grants.words.contains_key(&id))
            .await?;
        let registration = self
            .exports
            .grants
            .lock()
            .unwrap()
            .words
            .remove(&id)
            .ok_or_else(|| unknown_export(id))?;
        registration.deregister().map(drop)
    }

    fn publish(
        self: &Arc<Self>,
        pd: &Arc<ProtectionDomain>,
        bytes: Vec<u8>,
        access: RemoteAccess,
    ) -> Result<ExportedRegion> {
        let capacity = bytes.len();
        let mr = pd.reg_mr_owned(bytes, access.flags())?;
        let descriptor = RemoteRegion::new(mr.addr(), mr.rkey(), capacity, access)?;
        let id = self.insert(|grants, id| {
            grants.owned.insert(id, mr);
        })?;
        Ok(ExportedRegion {
            life: self.clone(),
            id,
            descriptor,
        })
    }

    pub(super) fn publish_shared(
        self: &Arc<Self>,
        pd: &Arc<ProtectionDomain>,
        memory: SharedRegisteredMemory,
    ) -> Result<SharedExport> {
        terminal_state(pd)?;
        let descriptor = memory.descriptor(pd)?;
        let memory = Arc::new(memory);
        let id = self.insert(|grants, id| {
            grants.shared.insert(id, memory.clone());
        })?;
        Ok(SharedExport {
            life: self.clone(),
            id,
            descriptor,
            memory,
        })
    }

    fn insert(&self, insert: impl FnOnce(&mut Grants, ExportId)) -> Result<ExportId> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let id = ExportId(
            NEXT_ID
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .map_err(|_| Error::ConnectionFault("export IDs exhausted"))?,
        );
        let mut grants = self.exports.grants.lock().unwrap();
        if self.is_closing() || grants.sender.is_none() {
            return Err(Error::ConnectionFault("QP closing during publication"));
        }
        insert(&mut grants, id);
        Ok(id)
    }

    async fn wait_for_drain(
        &self,
        id: ExportId,
        contains: impl FnOnce(&Grants) -> bool,
    ) -> Result<()> {
        if !contains(&self.exports.grants.lock().unwrap()) {
            return Err(unknown_export(id));
        }
        if !self.is_closing() {
            return Err(Error::ConnectionFault(
                "close or abort the connection before reclaiming",
            ));
        }
        self.exports.retired().await
    }

    pub(super) fn retire_exports(self: &Arc<Self>, qp: &VerbsQp) -> Result<()> {
        if self.exports.len() != 0 {
            qp.stop_responder(terminal_state(qp.pd())?)?;
        }
        match qp {
            VerbsQp::Managed { retired, .. } => {
                retired.get_or_init(|| RetiredQp(self.clone()));
            }
            #[cfg(test)]
            VerbsQp::Raw(_) => self.exports.finish(true),
        }
        Ok(())
    }

    pub(super) async fn reclaim(&self, id: ExportId) -> Result<Vec<u8>> {
        self.wait_for_drain(id, |grants| grants.owned.contains_key(&id))
            .await?;
        let mr = self
            .exports
            .grants
            .lock()
            .unwrap()
            .owned
            .remove(&id)
            .ok_or_else(|| unknown_export(id))?;
        // No cancellation point or registry lock between removal and deregistration.
        mr.into_vec()
    }

    pub(super) async fn reclaim_shared(&self, id: ExportId) -> Result<()> {
        self.wait_for_drain(id, |grants| grants.shared.contains_key(&id))
            .await?;
        let memory = self
            .exports
            .grants
            .lock()
            .unwrap()
            .shared
            .remove(&id)
            .ok_or_else(|| unknown_export(id))?;
        memory.close()
    }
}

fn unknown_export(id: ExportId) -> Error {
    Error::InvalidArg(format!("unknown or already released export {id:?}"))
}

impl Exports {
    pub(super) fn len(&self) -> usize {
        let grants = self.grants.lock().unwrap();
        grants.owned.len() + grants.shared.len() + grants.words.len()
    }

    pub(super) async fn retired(&self) -> Result<()> {
        if self.drained.clone().await != Ok(true) {
            return Err(Error::ConnectionFault("QP retirement not established"));
        }
        Ok(())
    }

    pub(super) fn fail_drain(&self) {
        self.finish(false);
    }

    fn finish(&self, retired: bool) {
        let mut grants = self.grants.lock().unwrap();
        if let Some(sender) = grants.sender.take() {
            grants.retired = retired;
            drop(grants);
            let _ = sender.send(retired);
        }
    }
}

impl Drop for Exports {
    fn drop(&mut self) {
        let grants = self.grants.get_mut().unwrap_or_else(|err| err.into_inner());
        if grants.retired {
            return;
        }
        let count = grants.owned.len() + grants.shared.len() + grants.words.len();
        if count != 0 {
            for (_, mr) in grants.owned.drain() {
                mr.quarantine();
            }
            for (_, memory) in grants.shared.drain() {
                std::mem::forget(memory);
            }
            for (_, registration) in grants.words.drain() {
                registration.quarantine();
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
    /// finish release through [`super::QueuePair::reclaim_export`].
    pub fn id(&self) -> ExportId {
        self.id
    }

    /// Share only with the intended peer, for the agreed access period.
    pub fn descriptor(&self) -> RemoteRegion {
        self.descriptor
    }

    /// After close or abort, await QP retirement and deregister exactly once.
    /// Cancellation leaves the original allocation recoverable by receipt or ID.
    /// Relies on the Linux provider stopping DMA before releasing the MR.
    pub async fn reclaim(&self) -> Result<Vec<u8>> {
        self.life.reclaim(self.id).await
    }
}

/// Published remote-write heap buffer. Dropping the receipt detaches it.
/// See [`SharedRegisteredMemory`] for the Linux DMA assumptions.
#[must_use = "retain the receipt for copy-out or record its ID for release"]
pub struct SharedExport {
    life: Arc<Lifecycle>,
    id: ExportId,
    descriptor: RemoteRegion,
    memory: Arc<SharedRegisteredMemory>,
}

impl SharedExport {
    /// Identifier for releasing this shared registration through its queue pair.
    pub fn id(&self) -> ExportId {
        self.id
    }

    /// Descriptor the peer can use to write into the published buffer.
    pub fn descriptor(&self) -> RemoteRegion {
        self.descriptor
    }

    /// Copy out without borrowing remote-writable bytes. Not an atomic snapshot.
    pub fn read_into(&self, offset: usize, dst: &mut [u8]) -> Result<()> {
        self.memory.read_into(offset, dst)
    }

    /// After close or abort, wait for the responder and active local copies.
    pub async fn reclaim(&self) -> Result<()> {
        self.life.reclaim_shared(self.id).await
    }
}

#[cfg(test)]
mod tests {
    use super::RemoteAccess::*;
    use super::*;

    #[test]
    fn reciprocal_cm_failure_preserves_first_reason_and_dma_retirement() {
        use crate::v3::CloseReason;

        let life = Arc::new(Lifecycle::new());
        life.finish(CloseReason::PeerDisconnected);
        assert!(!life.cm_failed());
        life.finish(CloseReason::CmFailure);
        assert!(life.exports.retired().now_or_never().is_none());
        drop(RetiredQp(life.clone()));
        life.exports.retired().now_or_never().unwrap().unwrap();
        assert_eq!(
            life.closed().now_or_never(),
            Some(CloseReason::PeerDisconnected)
        );
        assert!(life.cm_failed());
    }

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
            let raw = life.exports.grants.lock().unwrap().owned[&export.id()].as_raw();
            drop(pd);
            let (attempts, mr) = fail_release(raw, || {
                life.request
                    .store(super::super::driver::ABORT, Ordering::Release);
                assert!(export.reclaim().now_or_never().is_none());
                if reclaim {
                    // No QP exists in this fixture.
                    life.exports.finish(true);
                    let Err(Error::Verbs(error)) = export.reclaim().now_or_never().unwrap() else {
                        panic!("failed deregistration must not return the allocation");
                    };
                    assert_eq!(error.raw_os_error(), Some(libc::EBUSY));
                } else {
                    life.exports.fail_drain();
                    assert!(matches!(
                        export.reclaim().now_or_never(),
                        Some(Err(Error::ConnectionFault(_)))
                    ));
                    assert_eq!(life.exports.len(), 1);
                }
                drop(export);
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

    #[test_log::test]
    fn failed_word_release_retains_the_same_atomic_storage_and_pd() {
        use crate::mr::release_test::fail_registration;

        let ctx = require_rdma_device!();
        let pd = ctx.alloc_pd().unwrap();
        let weak = Arc::downgrade(&pd);
        let life = Arc::new(Lifecycle::new());
        let words = RegisteredWords::register(&pd, &[1, 2]).unwrap();
        let raw = words.0.as_raw();
        let export = life.publish_words(&pd, words).unwrap();
        let descriptor = export.descriptor();
        drop(pd);
        let (attempts, retained) = fail_registration::<Arc<[AtomicU32]>>(raw, || {
            // No QP exists in this fixture.
            life.request
                .store(super::super::driver::ABORT, Ordering::Release);
            life.exports.finish(true);
            let Err(Error::Verbs(error)) = export.reclaim().now_or_never().unwrap() else {
                panic!("expected word deregistration failure");
            };
            assert_eq!(error.raw_os_error(), Some(libc::EBUSY));
            assert!(export.reclaim().now_or_never().unwrap().is_err());
            export.store(1, 42).unwrap();
            drop(export);
            drop(life);
        });
        assert_eq!(attempts, 1);
        assert_eq!(retained.storage().as_ptr() as u64, descriptor.addr());
        assert_eq!(retained.storage()[1].load(Ordering::Acquire), 42);
        assert!(weak.upgrade().is_some());
        drop(retained);
        assert!(weak.upgrade().is_none());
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
        for (allowed, denied) in [
            (Read, Write),
            (Write, Read),
            (Atomic, Read),
            (Atomic, Write),
        ] {
            let region = RemoteRegion::new(0, 0, 8, allowed).unwrap();
            assert_eq!(region.checked_addr(0, 8, allowed).unwrap(), 0);
            assert!(region.checked_addr(0, 8, denied).is_err());
            assert!(region.checked_addr(0, 0, ReadWrite).is_err());
        }
        let rw = RemoteRegion::new(0, 0, 8, ReadWrite).unwrap();
        assert!(rw.checked_addr(0, 8, Atomic).is_err());
        let atomic = RemoteRegion::new(1, 0, 15, Atomic).unwrap();
        assert!(atomic.checked_addr(0, 8, Atomic).is_err());
        assert_eq!(atomic.checked_addr(7, 8, Atomic).unwrap(), 8);
        assert!(atomic.checked_addr(7, 4, Atomic).is_err());
    }
}
