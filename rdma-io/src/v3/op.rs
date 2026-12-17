//! Owned operation descriptors. Constructing a descriptor does not post work.

use super::{RdmaBuf, RdmaBufMut, buf};
use crate::pd::ProtectionDomain;
use crate::wc::{WcOpcode, WorkCompletion};
use crate::{Error, Result};

pub(super) mod private {
    use super::*;

    pub struct Terminal(pub(in crate::v3) Result<WorkCompletion>);

    pub struct Prepared(pub(in crate::v3) Option<crate::wr::Sge>);

    impl Prepared {
        pub(super) fn new(addr: u64, len: usize, lkey: u32) -> Result<Self> {
            let len = u32::try_from(len).map_err(|_| {
                Error::InvalidArg("buffer length exceeds the verbs SGE limit".into())
            })?;
            // A zero-length verbs SGE can denote 2^32 bytes. Use no SGE instead.
            Ok(Self(
                (len != 0).then(|| crate::wr::Sge::new(addr, len, lkey)),
            ))
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Direction {
        Send,
        Recv,
    }

    pub trait Sealed<Output> {
        const DIRECTION: Direction;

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
    const DIRECTION: private::Direction = private::Direction::Send;

    fn prepare(&mut self, pd: &ProtectionDomain) -> Result<private::Prepared> {
        let lkey = buf::local_key(&self.0, pd)?;
        let payload = self.0.as_slice();
        private::Prepared::new(payload.as_ptr() as u64, payload.len(), lkey)
    }

    fn finish(self, completion: private::Terminal) -> (Result<()>, B) {
        let result = completion.0.and_then(|wc| match wc.opcode() {
            WcOpcode::Send => Ok(()),
            _ => Err(Error::ConnectionFault("unexpected SEND completion opcode")),
        });
        (result, self.0)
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
    const DIRECTION: private::Direction = private::Direction::Recv;

    fn prepare(&mut self, pd: &ProtectionDomain) -> Result<private::Prepared> {
        let lkey = buf::local_key(&self.0, pd)?;
        let destination = self.0.as_mut_slice();
        private::Prepared::new(destination.as_mut_ptr() as u64, destination.len(), lkey)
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
        const DIRECTION: private::Direction = private::Direction::Send;

        fn prepare(&mut self, _: &ProtectionDomain) -> Result<private::Prepared> {
            Ok(private::Prepared(None))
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
