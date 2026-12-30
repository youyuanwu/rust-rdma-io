//! Owned operation descriptors. Constructing a descriptor does not post work.

use super::{RdmaBuf, RdmaBufMut, RemoteAccess, RemoteRegion, buf, provider};
use crate::pd::ProtectionDomain;
use crate::wc::{WcOpcode, WorkCompletion};
use crate::wr::{Sge, WrOpcode};
use crate::{Error, Result};

pub(super) mod private {
    use super::*;

    pub struct Terminal(pub(in crate::v3) Result<WorkCompletion>);

    impl Terminal {
        pub(in crate::v3) fn from_wc(wc: WorkCompletion) -> Self {
            Self(if wc.is_success() {
                Ok(wc)
            } else {
                Err(Error::WorkCompletion {
                    status: wc.status_raw(),
                    vendor_err: wc.vendor_err(),
                })
            })
        }
    }

    pub struct Prepared {
        pub(in crate::v3) sge: Option<Sge>,
        pub(in crate::v3) second: Option<Sge>,
        pub(in crate::v3) remote: Option<(u64, u32)>,
        pub(in crate::v3) imm: Option<u32>,
        pub(in crate::v3) atomic: Option<(u64, u64)>,
    }

    impl Prepared {
        pub(super) fn new(addr: u64, len: usize, lkey: u32) -> Result<Self> {
            let len = u32::try_from(len).map_err(|_| {
                Error::InvalidArg("buffer length exceeds the verbs SGE limit".into())
            })?;
            // A zero-length verbs SGE can denote 2^32 bytes. Use no SGE instead.
            Ok(Self {
                sge: (len != 0).then(|| Sge::new(addr, len, lkey)),
                second: None,
                remote: None,
                imm: None,
                atomic: None,
            })
        }

        pub(super) fn source(
            buf: &impl Payload,
            pd: &ProtectionDomain,
            imm: Option<u32>,
        ) -> Result<Self> {
            if imm.is_some() && pd.context().transport_type() != Some(rdma_io_sys::IBV_TRANSPORT_IB)
            {
                return Err(Error::InvalidArg(
                    "immediate data requires InfiniBand or RoCE".into(),
                ));
            }
            let mut prepared = buf.prepare_source(pd)?;
            prepared.imm = imm;
            Ok(prepared)
        }

        pub(super) fn destination(
            buf: &mut impl RdmaBufMut,
            pd: &ProtectionDomain,
        ) -> Result<Self> {
            let lkey = buf::local_key(buf, pd)?;
            let destination = buf.as_mut_slice();
            Self::new(destination.as_mut_ptr() as u64, destination.len(), lkey)
        }

        pub(super) fn with_remote(
            mut self,
            remote: RemoteRegion,
            offset: usize,
            access: RemoteAccess,
        ) -> Result<Self> {
            let len = self
                .sge
                .as_ref()
                .map_or(0, Sge::length)
                .checked_add(self.second.as_ref().map_or(0, Sge::length))
                .filter(|&n| u32::try_from(n).is_ok())
                .ok_or_else(|| Error::InvalidArg("transfer exceeds u32".into()))?;
            // SIW consumes the first destination SGE even for a zero-SGE READ.
            if access == RemoteAccess::Read && len == 0 {
                return Err(Error::InvalidArg("RDMA READ requires a destination".into()));
            }
            self.remote = Some((remote.checked_addr(offset, len, access)?, remote.rkey()));
            Ok(self)
        }
    }

    pub trait Source {
        fn prepare_source(&self, pd: &ProtectionDomain) -> Result<Prepared>;
    }

    impl<B: RdmaBuf> Source for B {
        fn prepare_source(&self, pd: &ProtectionDomain) -> Result<Prepared> {
            let lkey = buf::local_key(self, pd)?;
            let payload = self.as_slice();
            Prepared::new(payload.as_ptr() as u64, payload.len(), lkey)
        }
    }

    impl Source for () {
        fn prepare_source(&self, _: &ProtectionDomain) -> Result<Prepared> {
            Prepared::new(0, 0, 0)
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Direction {
        Send,
        Recv,
    }

    pub enum Kind {
        Send,
        Recv,
        Read,
        Write,
        CompareAndSwap,
        FetchAndAdd,
    }

    impl Kind {
        pub(in crate::v3) fn send_opcode(self, imm: Option<u32>) -> Option<WrOpcode> {
            match self {
                Self::Send => Some(imm.map_or(WrOpcode::Send, WrOpcode::SendWithImm)),
                Self::Write => Some(imm.map_or(WrOpcode::RdmaWrite, WrOpcode::RdmaWriteWithImm)),
                Self::Read => Some(WrOpcode::RdmaRead),
                Self::CompareAndSwap => Some(WrOpcode::AtomicCmpAndSwp),
                Self::FetchAndAdd => Some(WrOpcode::AtomicFetchAndAdd),
                Self::Recv => None,
            }
        }
    }

    pub trait Sealed<Output> {
        const KIND: Kind;
        const DIRECTION: Direction = match Self::KIND {
            Kind::Recv => Direction::Recv,
            _ => Direction::Send,
        };
        const USES_READ_CREDIT: bool = matches!(
            Self::KIND,
            Kind::Read | Kind::CompareAndSwap | Kind::FetchAndAdd
        );

        fn prepare(&mut self, pd: &ProtectionDomain) -> Result<Prepared>;

        fn finish(self, completion: Terminal) -> Output;
    }
}

/// An operation whose inputs stay owned until its terminal completion.
pub trait Operation: private::Sealed<Self::Output> + std::marker::Send + 'static {
    /// The result collected by the operation's [`super::Submitted`] ticket.
    type Output: std::marker::Send;
}

/// A registered [`RdmaBuf`] or `()` for a payload-free immediate operation.
pub trait Payload: private::Source + std::marker::Send {}

impl<B: RdmaBuf> Payload for B {}
impl Payload for () {}

/// One or two nonempty leases held together until a single WRITE completes.
/// Only used on QPs prepared with two send SGEs.
pub(super) struct WriteBuffers(pub super::RegisteredBuf, pub Option<super::RegisteredBuf>);

impl private::Source for WriteBuffers {
    fn prepare_source(&self, pd: &ProtectionDomain) -> Result<private::Prepared> {
        let mut prepared = self.0.prepare_source(pd)?;
        if let Some(second) = &self.1 {
            if self.0.is_empty() || second.is_empty() {
                return Err(Error::InvalidArg("empty segment in two-SGE WRITE".into()));
            }
            prepared.second = second.prepare_source(pd)?.sge;
        }
        Ok(prepared)
    }
}

impl Payload for WriteBuffers {}

/// Send a message, optionally with raw immediate data.
pub struct Send<B> {
    buf: B,
    imm: Option<u32>,
}

impl<B: RdmaBuf> Send<B> {
    /// Prepare a SEND of the buffer's readable bytes without immediate data.
    pub fn new(buf: B) -> Self {
        Self { buf, imm: None }
    }
}

impl<B: Payload> Send<B> {
    /// SEND_WITH_IMM. Pass `()` to send only the immediate word.
    pub fn with_imm(buf: B, imm: u32) -> Self {
        Self {
            buf,
            imm: Some(imm),
        }
    }

    /// Recover the buffer from an unposted operation.
    pub fn into_inner(self) -> B {
        self.buf
    }
}

impl<B: Payload + 'static> Operation for Send<B> {
    type Output = (Result<()>, B);
}

impl<B: Payload> private::Sealed<(Result<()>, B)> for Send<B> {
    const KIND: private::Kind = private::Kind::Send;

    fn prepare(&mut self, pd: &ProtectionDomain) -> Result<private::Prepared> {
        private::Prepared::source(&self.buf, pd, self.imm)
    }

    fn finish(self, completion: private::Terminal) -> (Result<()>, B) {
        let result = completion.0.and_then(|wc| match wc.opcode() {
            WcOpcode::Send => Ok(()),
            _ => Err(Error::ConnectionFault("unexpected SEND completion opcode")),
        });
        (result, self.buf)
    }
}

/// Read from a peer into the entire writable view of a local buffer.
pub struct Read<B> {
    buf: B,
    remote: RemoteRegion,
    offset: usize,
}

impl<B: RdmaBufMut> Read<B> {
    /// Prepare a READ starting at a byte offset within the peer's region.
    pub fn new(buf: B, remote: RemoteRegion, offset: usize) -> Self {
        Self {
            buf,
            remote,
            offset,
        }
    }

    /// Recover the destination from an unposted operation.
    pub fn into_inner(self) -> B {
        self.buf
    }
}

impl<B: RdmaBufMut + 'static> Operation for Read<B> {
    type Output = (Result<()>, B);
}

impl<B: RdmaBufMut> private::Sealed<(Result<()>, B)> for Read<B> {
    const KIND: private::Kind = private::Kind::Read;

    fn prepare(&mut self, pd: &ProtectionDomain) -> Result<private::Prepared> {
        private::Prepared::destination(&mut self.buf, pd)?.with_remote(
            self.remote,
            self.offset,
            RemoteAccess::Read,
        )
    }

    fn finish(mut self, completion: private::Terminal) -> (Result<()>, B) {
        let result = completion.0.and_then(|wc| {
            provider::validate_read_completion(buf::context(&self.buf), wc, self.buf.capacity())?;
            self.buf.set_len(self.buf.capacity())
        });
        (result, self.buf)
    }
}

fn prepare_atomic(
    buf: &mut impl RdmaBufMut,
    pd: &ProtectionDomain,
    remote: RemoteRegion,
    offset: usize,
    compare_add: u64,
    swap: u64,
) -> Result<private::Prepared> {
    if !provider::supports_atomics(pd.context()) {
        return Err(Error::InvalidArg(
            "device does not support RDMA atomics".into(),
        ));
    }
    let lkey = buf::local_key(buf, pd)?;
    let dst = buf.as_mut_slice();
    let addr = dst.as_mut_ptr() as u64;
    if dst.len() < 8 || !addr.is_multiple_of(8) {
        return Err(Error::InvalidArg(
            "atomics require an aligned 8-byte destination".into(),
        ));
    }
    let mut prepared =
        private::Prepared::new(addr, 8, lkey)?.with_remote(remote, offset, RemoteAccess::Atomic)?;
    prepared.atomic = Some((compare_add, swap));
    Ok(prepared)
}

fn finish_atomic<B: RdmaBufMut>(
    mut buf: B,
    completion: private::Terminal,
    opcode: WcOpcode,
) -> (Result<u64>, B) {
    let result = completion.0.and_then(|wc| {
        if wc.opcode() != opcode || wc.byte_len() != 8 {
            return Err(Error::ConnectionFault("invalid atomic completion"));
        }
        buf.set_len(8)?;
        Ok(u64::from_ne_bytes(
            buf.as_slice().try_into().expect("8-byte result"),
        ))
    });
    (result, buf)
}

/// Compare and conditionally replace a remote word. The first eight bytes
/// of `buf` must be aligned and receive the original native-endian value.
pub struct CompareAndSwap<B> {
    buf: B,
    remote: RemoteRegion,
    offset: usize,
    compare: u64,
    swap: u64,
}

impl<B: RdmaBufMut> CompareAndSwap<B> {
    /// Prepare a conditional replacement at the remote byte offset, saving the old word in `buf`.
    pub fn new(buf: B, remote: RemoteRegion, offset: usize, compare: u64, swap: u64) -> Self {
        Self {
            buf,
            remote,
            offset,
            compare,
            swap,
        }
    }

    /// Recover the result buffer from an unposted compare-and-swap.
    pub fn into_inner(self) -> B {
        self.buf
    }
}

impl<B: RdmaBufMut + 'static> Operation for CompareAndSwap<B> {
    type Output = (Result<u64>, B);
}

impl<B: RdmaBufMut> private::Sealed<(Result<u64>, B)> for CompareAndSwap<B> {
    const KIND: private::Kind = private::Kind::CompareAndSwap;

    fn prepare(&mut self, pd: &ProtectionDomain) -> Result<private::Prepared> {
        prepare_atomic(
            &mut self.buf,
            pd,
            self.remote,
            self.offset,
            self.compare,
            self.swap,
        )
    }

    fn finish(self, completion: private::Terminal) -> (Result<u64>, B) {
        finish_atomic(self.buf, completion, WcOpcode::CompSwap)
    }
}

/// Add to a remote word. The first eight bytes of `buf` must be aligned
/// and receive the original native-endian value.
pub struct FetchAndAdd<B> {
    buf: B,
    remote: RemoteRegion,
    offset: usize,
    add: u64,
}

impl<B: RdmaBufMut> FetchAndAdd<B> {
    /// Prepare an addition at the remote byte offset, saving the old word in `buf`.
    pub fn new(buf: B, remote: RemoteRegion, offset: usize, add: u64) -> Self {
        Self {
            buf,
            remote,
            offset,
            add,
        }
    }

    /// Recover the result buffer from an unposted fetch-and-add.
    pub fn into_inner(self) -> B {
        self.buf
    }
}

impl<B: RdmaBufMut + 'static> Operation for FetchAndAdd<B> {
    type Output = (Result<u64>, B);
}

impl<B: RdmaBufMut> private::Sealed<(Result<u64>, B)> for FetchAndAdd<B> {
    const KIND: private::Kind = private::Kind::FetchAndAdd;

    fn prepare(&mut self, pd: &ProtectionDomain) -> Result<private::Prepared> {
        prepare_atomic(&mut self.buf, pd, self.remote, self.offset, self.add, 0)
    }

    fn finish(self, completion: private::Terminal) -> (Result<u64>, B) {
        finish_atomic(self.buf, completion, WcOpcode::FetchAdd)
    }
}

/// Write the readable payload of a local buffer into a peer's region.
pub struct Write<B> {
    buf: B,
    remote: RemoteRegion,
    offset: usize,
    imm: Option<u32>,
}

impl<B: RdmaBuf> Write<B> {
    /// Prepare a WRITE at the remote byte offset without an immediate notification.
    pub fn new(buf: B, remote: RemoteRegion, offset: usize) -> Self {
        Self {
            buf,
            remote,
            offset,
            imm: None,
        }
    }
}

impl<B: Payload> Write<B> {
    /// WRITE_WITH_IMM. Pass `()` for a zero-byte remote-write notification.
    pub fn with_imm(buf: B, remote: RemoteRegion, offset: usize, imm: u32) -> Self {
        Self {
            buf,
            remote,
            offset,
            imm: Some(imm),
        }
    }

    /// Recover the source from an unposted operation.
    pub fn into_inner(self) -> B {
        self.buf
    }
}

impl<B: Payload + 'static> Operation for Write<B> {
    type Output = (Result<()>, B);
}

impl<B: Payload> private::Sealed<(Result<()>, B)> for Write<B> {
    const KIND: private::Kind = private::Kind::Write;

    fn prepare(&mut self, pd: &ProtectionDomain) -> Result<private::Prepared> {
        private::Prepared::source(&self.buf, pd, self.imm)?.with_remote(
            self.remote,
            self.offset,
            RemoteAccess::Write,
        )
    }

    fn finish(self, completion: private::Terminal) -> (Result<()>, B) {
        let result = completion.0.and_then(|wc| match wc.opcode() {
            WcOpcode::RdmaWrite => Ok(()),
            _ => Err(Error::ConnectionFault(
                "unexpected RDMA WRITE completion opcode",
            )),
        });
        (result, self.buf)
    }
}

/// Receive into the writable capacity of an owned registered buffer.
pub struct Recv<B>(B);

impl<B: RdmaBufMut> Recv<B> {
    /// Prepare a receive using the buffer's writable capacity.
    pub fn new(buf: B) -> Self {
        Self(buf)
    }

    /// Recover the buffer from an unposted operation.
    pub fn into_inner(self) -> B {
        self.0
    }
}

/// What consumed a posted receive. Immediate values preserve the raw verbs bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecvEvent {
    /// The returned receive buffer contains `len` bytes.
    Message {
        /// Bytes delivered into the posted buffer.
        len: usize,
        /// Raw immediate word for SEND_WITH_IMM, absent for a plain SEND.
        imm: Option<u32>,
    },
    /// The payload went to a separate remote-write region, not the receive buffer.
    RemoteWrite {
        /// Bytes reported for the remote WRITE, possibly zero for a notification.
        len: usize,
        /// Raw immediate word supplied by the writer.
        imm: u32,
    },
}

impl RecvEvent {
    fn decode(wc: WorkCompletion) -> Result<Self> {
        let len = wc.byte_len() as usize;
        match (wc.opcode(), wc.immediate()) {
            (WcOpcode::Recv, imm) => Ok(Self::Message { len, imm }),
            (WcOpcode::RecvRdmaWithImm, Some(imm)) => Ok(Self::RemoteWrite { len, imm }),
            _ => Err(Error::ConnectionFault("invalid RECV completion")),
        }
    }
}

impl<B: RdmaBufMut + 'static> Operation for Recv<B> {
    type Output = (Result<RecvEvent>, B);
}

impl<B: RdmaBufMut> private::Sealed<(Result<RecvEvent>, B)> for Recv<B> {
    const KIND: private::Kind = private::Kind::Recv;

    fn prepare(&mut self, pd: &ProtectionDomain) -> Result<private::Prepared> {
        private::Prepared::destination(&mut self.0, pd)
    }

    fn finish(mut self, completion: private::Terminal) -> (Result<RecvEvent>, B) {
        let result = completion.0.and_then(RecvEvent::decode).and_then(|event| {
            if let RecvEvent::Message { len, .. } = event {
                self.0.set_len(len)?;
            }
            Ok(event)
        });
        (result, self.0)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Debug)]
    pub struct Probe(pub Arc<()>);

    impl Operation for Probe {
        type Output = (Result<u32>, Arc<()>);
    }

    impl private::Sealed<(Result<u32>, Arc<()>)> for Probe {
        const KIND: private::Kind = private::Kind::Send;

        fn prepare(&mut self, _: &ProtectionDomain) -> Result<private::Prepared> {
            private::Prepared::new(0, 0, 0)
        }

        fn finish(self, completion: private::Terminal) -> <Self as Operation>::Output {
            (completion.0.map(|wc| wc.byte_len()), self.0)
        }
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn reject_sge_lengths_that_would_truncate() {
        assert!(matches!(
            private::Prepared::new(0, u32::MAX as usize + 1, 0),
            Err(Error::InvalidArg(_))
        ));
    }

    #[test]
    fn wrapped_write_checks_the_combined_length() {
        let region = RemoteRegion::new(0x1000, 1, 10, RemoteAccess::Write).unwrap();
        let mut write = private::Prepared::new(0x2000, 3, 5).unwrap();
        write.second = Some(Sge::new(0x3000, 5, 5));
        assert!(write.with_remote(region, 3, RemoteAccess::Write).is_err());
        let mut oversized = private::Prepared::new(0x2000, u32::MAX as usize, 5).unwrap();
        oversized.second = Some(Sge::new(0x3000, 1, 5));
        assert!(matches!(
            oversized.with_remote(region, 0, RemoteAccess::Write),
            Err(Error::InvalidArg(message)) if message == "transfer exceeds u32"
        ));
    }

    #[test]
    fn receive_uses_opcode_and_flags_even_with_zero_immediate() {
        let mut wc = WorkCompletion::default();
        wc.inner.opcode = rdma_io_sys::IBV_WC_RECV;
        wc.inner.byte_len = 12;
        assert_eq!(
            RecvEvent::decode(wc).unwrap(),
            RecvEvent::Message { len: 12, imm: None }
        );
        wc.inner.wc_flags = rdma_io_sys::IBV_WC_WITH_IMM;
        wc.inner.__bindgen_anon_1.imm_data = 0;
        assert_eq!(
            RecvEvent::decode(wc).unwrap(),
            RecvEvent::Message {
                len: 12,
                imm: Some(0)
            }
        );
        wc.inner.opcode = rdma_io_sys::IBV_WC_RECV_RDMA_WITH_IMM;
        assert_eq!(
            RecvEvent::decode(wc).unwrap(),
            RecvEvent::RemoteWrite { len: 12, imm: 0 }
        );
        wc.inner.wc_flags = 0;
        assert!(RecvEvent::decode(wc).is_err());
        wc.inner.wc_flags = rdma_io_sys::IBV_WC_WITH_IMM;
        wc.inner.status = rdma_io_sys::IBV_WC_WR_FLUSH_ERR;
        assert_eq!(wc.immediate(), None);
    }
}
