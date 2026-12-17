//! Owned operation descriptors. Constructing a descriptor does not post work.

use super::{RdmaBuf, RdmaBufMut, RemoteAccess, RemoteRegion, buf};
use crate::pd::ProtectionDomain;
use crate::wc::{WcOpcode, WorkCompletion};
use crate::wr::{Sge, WrOpcode};
use crate::{Error, Result};

pub(super) mod private {
    use super::*;

    pub struct Terminal(pub(in crate::v3) Result<WorkCompletion>);

    pub struct Prepared {
        pub(in crate::v3) sge: Option<Sge>,
        pub(in crate::v3) remote: Option<(u64, u32)>,
    }

    impl Prepared {
        pub(super) fn new(addr: u64, len: usize, lkey: u32) -> Result<Self> {
            let len = u32::try_from(len).map_err(|_| {
                Error::InvalidArg("buffer length exceeds the verbs SGE limit".into())
            })?;
            // A zero-length verbs SGE can denote 2^32 bytes. Use no SGE instead.
            Ok(Self {
                sge: (len != 0).then(|| Sge::new(addr, len, lkey)),
                remote: None,
            })
        }

        pub(super) fn source(buf: &impl RdmaBuf, pd: &ProtectionDomain) -> Result<Self> {
            let lkey = buf::local_key(buf, pd)?;
            let payload = buf.as_slice();
            Self::new(payload.as_ptr() as u64, payload.len(), lkey)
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
            let len = self.sge.as_ref().map_or(0, |sge| sge.inner.length as usize);
            // SIW consumes the first destination SGE even for a zero-SGE READ.
            if access == RemoteAccess::Read && len == 0 {
                return Err(Error::InvalidArg("RDMA READ requires a destination".into()));
            }
            self.remote = Some((remote.checked_addr(offset, len, access)?, remote.rkey()));
            Ok(self)
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Direction {
        Send,
        Recv,
    }

    pub trait Sealed<Output> {
        const SEND_OPCODE: Option<WrOpcode>;
        const DIRECTION: Direction = match Self::SEND_OPCODE {
            Some(_) => Direction::Send,
            None => Direction::Recv,
        };
        const IS_READ: bool = matches!(Self::SEND_OPCODE, Some(WrOpcode::RdmaRead));

        fn prepare(&mut self, pd: &ProtectionDomain) -> Result<Prepared>;

        fn finish(self, completion: Terminal) -> Output;
    }
}

/// An operation whose inputs stay owned until its terminal completion.
pub trait Operation: private::Sealed<Self::Output> + std::marker::Send + 'static {
    /// The result collected by the operation's [`super::Submitted`] ticket.
    type Output: std::marker::Send;
}

/// Send the readable payload of an owned registered buffer.
pub struct Send<B>(B);

impl<B: RdmaBuf> Send<B> {
    pub fn new(buf: B) -> Self {
        Self(buf)
    }

    /// Recover the buffer from an unposted operation.
    pub fn into_inner(self) -> B {
        self.0
    }
}

impl<B: RdmaBuf + 'static> Operation for Send<B> {
    type Output = (Result<()>, B);
}

impl<B: RdmaBuf> private::Sealed<(Result<()>, B)> for Send<B> {
    const SEND_OPCODE: Option<WrOpcode> = Some(WrOpcode::Send);

    fn prepare(&mut self, pd: &ProtectionDomain) -> Result<private::Prepared> {
        private::Prepared::source(&self.0, pd)
    }

    fn finish(self, completion: private::Terminal) -> (Result<()>, B) {
        let result = completion.0.and_then(|wc| match wc.opcode() {
            WcOpcode::Send => Ok(()),
            _ => Err(Error::ConnectionFault("unexpected SEND completion opcode")),
        });
        (result, self.0)
    }
}

/// Read from a peer into the entire writable view of a local buffer.
pub struct Read<B> {
    buf: B,
    remote: RemoteRegion,
    offset: usize,
}

impl<B: RdmaBufMut> Read<B> {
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
    const SEND_OPCODE: Option<WrOpcode> = Some(WrOpcode::RdmaRead);

    fn prepare(&mut self, pd: &ProtectionDomain) -> Result<private::Prepared> {
        private::Prepared::destination(&mut self.buf, pd)?.with_remote(
            self.remote,
            self.offset,
            RemoteAccess::Read,
        )
    }

    fn finish(mut self, completion: private::Terminal) -> (Result<()>, B) {
        let result = completion.0.and_then(|wc| {
            if wc.opcode() != WcOpcode::RdmaRead || wc.byte_len() as usize != self.buf.capacity() {
                return Err(Error::ConnectionFault("invalid RDMA READ completion"));
            }
            self.buf.set_len(self.buf.capacity())
        });
        (result, self.buf)
    }
}

/// Write the readable payload of a local buffer into a peer's region.
pub struct Write<B> {
    buf: B,
    remote: RemoteRegion,
    offset: usize,
}

impl<B: RdmaBuf> Write<B> {
    pub fn new(buf: B, remote: RemoteRegion, offset: usize) -> Self {
        Self {
            buf,
            remote,
            offset,
        }
    }

    /// Recover the source from an unposted operation.
    pub fn into_inner(self) -> B {
        self.buf
    }
}

impl<B: RdmaBuf + 'static> Operation for Write<B> {
    type Output = (Result<()>, B);
}

impl<B: RdmaBuf> private::Sealed<(Result<()>, B)> for Write<B> {
    const SEND_OPCODE: Option<WrOpcode> = Some(WrOpcode::RdmaWrite);

    fn prepare(&mut self, pd: &ProtectionDomain) -> Result<private::Prepared> {
        private::Prepared::source(&self.buf, pd)?.with_remote(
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
    Message { len: usize, imm: Option<u32> },
    /// The payload went to a separate remote-write region, not the receive buffer.
    RemoteWrite { len: usize, imm: u32 },
}

impl RecvEvent {
    fn decode(wc: WorkCompletion) -> Result<Self> {
        let len = wc.byte_len() as usize;
        let imm = (wc.wc_flags() & rdma_io_sys::IBV_WC_WITH_IMM != 0).then(|| wc.imm_data());
        match (wc.opcode(), imm) {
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
    const SEND_OPCODE: Option<WrOpcode> = None;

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
        const SEND_OPCODE: Option<WrOpcode> = Some(WrOpcode::Send);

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
    }
}
