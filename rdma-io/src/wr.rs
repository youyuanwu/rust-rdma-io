//! Work Request builders and related types.

use rdma_io_sys::*;

/// QP type enum (typed wrapper over `ibv_qp_type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QpType {
    /// Reliable connected transport.
    Rc,
    /// Unreliable connected transport.
    Uc,
    /// Unreliable datagram transport.
    Ud,
    /// Extended reliable connection send queue pair.
    XrcSend,
    /// Extended reliable connection receive queue pair.
    XrcRecv,
    /// Raw packet queue pair.
    RawPacket,
    /// Provider-defined queue pair type.
    Driver,
}

impl QpType {
    /// Convert to the raw `ibv_qp_type` constant.
    pub fn as_raw(self) -> u32 {
        match self {
            Self::Rc => IBV_QPT_RC,
            Self::Uc => IBV_QPT_UC,
            Self::Ud => IBV_QPT_UD,
            Self::XrcSend => IBV_QPT_XRC_SEND,
            Self::XrcRecv => IBV_QPT_XRC_RECV,
            Self::RawPacket => IBV_QPT_RAW_PACKET,
            Self::Driver => IBV_QPT_DRIVER,
        }
    }

    /// Convert from a raw `ibv_qp_type` value.
    pub fn from_raw(v: u32) -> Option<Self> {
        match v {
            IBV_QPT_RC => Some(Self::Rc),
            IBV_QPT_UC => Some(Self::Uc),
            IBV_QPT_UD => Some(Self::Ud),
            IBV_QPT_XRC_SEND => Some(Self::XrcSend),
            IBV_QPT_XRC_RECV => Some(Self::XrcRecv),
            IBV_QPT_RAW_PACKET => Some(Self::RawPacket),
            IBV_QPT_DRIVER => Some(Self::Driver),
            _ => None,
        }
    }
}

/// QP state enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QpState {
    /// Initial state with no active queues.
    Reset,
    /// Initialized with local parameters, ready for receive posting.
    Init,
    /// Ready to receive traffic from the peer.
    Rtr,
    /// Ready to send and receive traffic.
    Rts,
    /// Send queue draining or drained.
    Sqd,
    /// Send queue error state.
    Sqe,
    /// Error state in which outstanding work is flushed.
    Err,
    /// Queue pair state not recognized by this wrapper.
    Unknown,
}

impl QpState {
    /// Convert to raw `ibv_qp_state`.
    pub fn as_raw(self) -> u32 {
        match self {
            Self::Reset => IBV_QPS_RESET,
            Self::Init => IBV_QPS_INIT,
            Self::Rtr => IBV_QPS_RTR,
            Self::Rts => IBV_QPS_RTS,
            Self::Sqd => IBV_QPS_SQD,
            Self::Sqe => IBV_QPS_SQE,
            Self::Err => IBV_QPS_ERR,
            Self::Unknown => IBV_QPS_UNKNOWN,
        }
    }

    /// Convert from raw value.
    pub fn from_raw(v: u32) -> Self {
        match v {
            IBV_QPS_RESET => Self::Reset,
            IBV_QPS_INIT => Self::Init,
            IBV_QPS_RTR => Self::Rtr,
            IBV_QPS_RTS => Self::Rts,
            IBV_QPS_SQD => Self::Sqd,
            IBV_QPS_SQE => Self::Sqe,
            IBV_QPS_ERR => Self::Err,
            _ => Self::Unknown,
        }
    }
}

bitflags::bitflags! {
    /// Send flags for work requests.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct SendFlags: u32 {
        /// Wait for prior RDMA READs and atomics on this RC queue before execution.
        const FENCE = IBV_SEND_FENCE;
        /// Request a completion even when the queue does not signal every send.
        const SIGNALED = IBV_SEND_SIGNALED;
        /// Mark this operation as solicited for the peer's completion notifications.
        const SOLICITED = IBV_SEND_SOLICITED;
        /// Copy the payload into the work request during posting.
        const INLINE = IBV_SEND_INLINE;
        /// Request transmit checksum offload on a supporting device.
        const IP_CSUM = IBV_SEND_IP_CSUM;
    }
}

/// Scatter-Gather Entry — describes a memory buffer for a WR.
#[repr(transparent)]
#[derive(Clone, Copy, Default)]
pub struct Sge {
    inner: ibv_sge,
}

impl std::fmt::Debug for Sge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sge")
            .field("addr", &self.inner.addr)
            .field("length", &self.inner.length)
            .field("lkey", &self.inner.lkey)
            .finish()
    }
}

impl Sge {
    /// Create a new SGE.
    pub fn new(addr: u64, length: u32, lkey: u32) -> Self {
        Self {
            inner: ibv_sge { addr, length, lkey },
        }
    }

    pub(crate) fn length(&self) -> usize {
        self.inner.length as usize
    }

    fn list(entries: &mut [Self]) -> (*mut ibv_sge, i32) {
        let ptr = if entries.is_empty() {
            std::ptr::null_mut()
        } else {
            entries.as_mut_ptr().cast()
        };
        (ptr, entries.len() as i32)
    }
}

// Only a bad_wr pointing at this exact stack request proves rejection.
fn post_one<W>(mut wr: W, post: impl FnOnce(&mut W, &mut *mut W) -> i32) -> (i32, bool) {
    let mut bad = std::ptr::null_mut();
    let ret = post(&mut wr, &mut bad);
    (ret, std::ptr::eq(bad, &wr))
}

/// Builder for a receive work request.
pub struct RecvWr {
    pub(crate) wr_id: u64,
    pub(crate) sges: Vec<Sge>,
}

impl RecvWr {
    /// Create a new receive WR with the given WR id.
    pub fn new(wr_id: u64) -> Self {
        Self {
            wr_id,
            sges: Vec::new(),
        }
    }

    /// Add a scatter-gather entry.
    pub fn sg(mut self, sge: Sge) -> Self {
        self.sges.push(sge);
        self
    }

    /// Build the raw `ibv_recv_wr`. The caller must ensure `sges` outlives usage.
    pub(crate) fn build_raw(&mut self) -> ibv_recv_wr {
        Self::raw(self.wr_id, &mut self.sges)
    }

    pub(crate) fn post_single(
        wr_id: u64,
        mut sge: Option<Sge>,
        post: impl FnOnce(&mut ibv_recv_wr, &mut *mut ibv_recv_wr) -> i32,
    ) -> (i32, bool) {
        post_one(Self::raw(wr_id, sge.as_mut_slice()), post)
    }

    fn raw(wr_id: u64, entries: &mut [Sge]) -> ibv_recv_wr {
        let (sg_list, num_sge) = Sge::list(entries);
        ibv_recv_wr {
            wr_id,
            next: std::ptr::null_mut(),
            sg_list,
            num_sge,
        }
    }
}

/// Opcode for send work requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrOpcode {
    /// Deliver a message into a posted receive.
    Send,
    /// Deliver a message with an immediate word on the receive completion.
    SendWithImm(u32),
    /// Write local data into a remote memory region.
    RdmaWrite,
    /// Write remote memory and notify the peer through a posted receive.
    RdmaWriteWithImm(u32),
    /// Read remote memory into a local buffer.
    RdmaRead,
    /// Atomically compare and conditionally replace a remote word.
    AtomicCmpAndSwp,
    /// Atomically increment a remote word and fetch its previous value.
    AtomicFetchAndAdd,
    /// Bind a Memory Window to an MR sub-region (Type 2).
    BindMw,
    /// Invalidate a Memory Window's rkey (makes it unusable for remote access).
    LocalInv,
}

impl WrOpcode {
    fn as_raw(self) -> u32 {
        match self {
            Self::Send => IBV_WR_SEND,
            Self::SendWithImm(_) => IBV_WR_SEND_WITH_IMM,
            Self::RdmaWrite => IBV_WR_RDMA_WRITE,
            Self::RdmaWriteWithImm(_) => IBV_WR_RDMA_WRITE_WITH_IMM,
            Self::RdmaRead => IBV_WR_RDMA_READ,
            Self::AtomicCmpAndSwp => IBV_WR_ATOMIC_CMP_AND_SWP,
            Self::AtomicFetchAndAdd => IBV_WR_ATOMIC_FETCH_AND_ADD,
            Self::BindMw => IBV_WR_BIND_MW,
            Self::LocalInv => IBV_WR_LOCAL_INV,
        }
    }
}

/// Builder for a send work request.
pub struct SendWr {
    pub(crate) wr_id: u64,
    pub(crate) opcode: WrOpcode,
    pub(crate) send_flags: SendFlags,
    pub(crate) sges: Vec<Sge>,
    pub(crate) rdma_remote_addr: u64,
    pub(crate) rdma_rkey: u32,
    pub(crate) atomic_compare_add: u64,
    pub(crate) atomic_swap: u64,
    // MW bind fields (for BindMw opcode)
    pub(crate) bind_mw_mw: *mut ibv_mw,
    pub(crate) bind_mw_rkey: u32,
    pub(crate) bind_mw_bind_info: ibv_mw_bind_info,
    // Local invalidation (for LocalInv opcode)
    pub(crate) invalidate_rkey: u32,
}

// Safety: The raw pointers (*mut ibv_mw, *mut ibv_mr in bind_info) are RDMA
// kernel-managed handles, safe to send between threads — same justification
// as OwnedMemoryRegion which also holds *mut ibv_mr.
unsafe impl Send for SendWr {}

impl SendWr {
    /// Create a new send WR.
    pub fn new(wr_id: u64, opcode: WrOpcode) -> Self {
        Self {
            wr_id,
            opcode,
            send_flags: SendFlags::empty(),
            sges: Vec::new(),
            rdma_remote_addr: 0,
            rdma_rkey: 0,
            atomic_compare_add: 0,
            atomic_swap: 0,
            bind_mw_mw: std::ptr::null_mut(),
            bind_mw_rkey: 0,
            bind_mw_bind_info: ibv_mw_bind_info::default(),
            invalidate_rkey: 0,
        }
    }

    /// Set send flags.
    pub fn flags(mut self, flags: SendFlags) -> Self {
        self.send_flags = flags;
        self
    }

    /// Add a scatter-gather entry.
    pub fn sg(mut self, sge: Sge) -> Self {
        self.sges.push(sge);
        self
    }

    /// Set RDMA remote address and rkey (for RDMA read/write ops).
    pub fn rdma(mut self, remote_addr: u64, rkey: u32) -> Self {
        self.rdma_remote_addr = remote_addr;
        self.rdma_rkey = rkey;
        self
    }

    /// Set atomic operation parameters (for CAS and FAA).
    pub fn atomic(mut self, remote_addr: u64, rkey: u32, compare_add: u64, swap: u64) -> Self {
        self.rdma_remote_addr = remote_addr;
        self.rdma_rkey = rkey;
        self.atomic_compare_add = compare_add;
        self.atomic_swap = swap;
        self
    }

    /// Set Memory Window bind parameters (for BindMw opcode).
    ///
    /// # Arguments
    /// * `mw` - Raw MW pointer to bind
    /// * `rkey` - New rkey to assign to the MW after binding
    /// * `mr` - Raw MR pointer that the MW will be bound to
    /// * `addr` - Start address within the MR
    /// * `length` - Length of the bound region
    /// * `access` - Access flags for the MW binding
    pub fn bind_mw(
        mut self,
        mw: *mut ibv_mw,
        rkey: u32,
        mr: *mut ibv_mr,
        addr: u64,
        length: u64,
        access: u32,
    ) -> Self {
        self.bind_mw_mw = mw;
        self.bind_mw_rkey = rkey;
        self.bind_mw_bind_info = ibv_mw_bind_info {
            mr,
            addr,
            length,
            mw_access_flags: access,
        };
        self
    }

    /// Set the rkey to invalidate (for LocalInv opcode).
    pub fn inv_rkey(mut self, rkey: u32) -> Self {
        self.invalidate_rkey = rkey;
        self
    }

    /// Build the raw `ibv_send_wr`. The caller must ensure `sges` outlives usage.
    pub(crate) fn build_raw(&mut self) -> ibv_send_wr {
        let (sg_list, num_sge) = Sge::list(&mut self.sges);
        self.raw(sg_list, num_sge)
    }

    pub(crate) fn post_stack(
        self,
        entries: &mut [Sge],
        post: impl FnOnce(&mut ibv_send_wr, &mut *mut ibv_send_wr) -> i32,
    ) -> (i32, bool) {
        assert!(self.sges.is_empty(), "mixed owned and stack SGEs");
        let (sg_list, num_sge) = Sge::list(entries);
        post_one(self.raw(sg_list, num_sge), post)
    }

    fn raw(&self, sg_list: *mut ibv_sge, num_sge: i32) -> ibv_send_wr {
        let mut wr = ibv_send_wr {
            wr_id: self.wr_id,
            opcode: self.opcode.as_raw(),
            send_flags: self.send_flags.bits(),
            sg_list,
            num_sge,
            next: std::ptr::null_mut(),
            ..Default::default()
        };

        // Set immediate data if applicable.
        match self.opcode {
            WrOpcode::SendWithImm(imm) | WrOpcode::RdmaWriteWithImm(imm) => {
                wr.__bindgen_anon_1.imm_data = imm;
            }
            WrOpcode::LocalInv => {
                wr.__bindgen_anon_1.invalidate_rkey = self.invalidate_rkey;
            }
            _ => {}
        }

        // Set RDMA fields.
        match self.opcode {
            WrOpcode::RdmaWrite | WrOpcode::RdmaWriteWithImm(_) | WrOpcode::RdmaRead => {
                wr.wr.rdma.remote_addr = self.rdma_remote_addr;
                wr.wr.rdma.rkey = self.rdma_rkey;
            }
            WrOpcode::AtomicCmpAndSwp | WrOpcode::AtomicFetchAndAdd => {
                wr.wr.atomic.remote_addr = self.rdma_remote_addr;
                wr.wr.atomic.compare_add = self.atomic_compare_add;
                wr.wr.atomic.swap = self.atomic_swap;
                wr.wr.atomic.rkey = self.rdma_rkey;
            }
            WrOpcode::BindMw => {
                wr.__bindgen_anon_2.bind_mw.mw = self.bind_mw_mw;
                wr.__bindgen_anon_2.bind_mw.rkey = self.bind_mw_rkey;
                wr.__bindgen_anon_2.bind_mw.bind_info = self.bind_mw_bind_info;
            }
            _ => {}
        }

        wr
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stack_posts_preserve_empty_payloads_and_confirm_only_matching_rejections() {
        let send = SendWr::new(17, WrOpcode::RdmaWriteWithImm(0x1234)).rdma(0x5678, 42);
        let result = send.post_stack(&mut [], |wr, bad| {
            assert!(wr.sg_list.is_null());
            assert_eq!(wr.num_sge, 0);
            assert_eq!(unsafe { wr.__bindgen_anon_1.imm_data }, 0x1234);
            assert_eq!(unsafe { wr.wr.rdma.remote_addr }, 0x5678);
            *bad = wr;
            libc::ENOMEM
        });
        assert_eq!(result, (libc::ENOMEM, true));

        let result = RecvWr::post_single(18, Some(Sge::new(123, 7, 9)), |wr, bad| {
            assert_eq!(wr.num_sge, 1);
            let sge = unsafe { *wr.sg_list };
            assert_eq!((sge.addr, sge.length, sge.lkey), (123, 7, 9));
            *bad = std::ptr::dangling_mut();
            libc::EIO
        });
        assert_eq!(result, (libc::EIO, false));
    }

    #[test]
    fn wrapped_write_posts_both_segments_in_order_with_one_immediate() {
        let mut entries = [Sge::new(0x1ffe, 2, 7), Sge::new(0x1000, 5, 7)];
        let raw = entries.as_mut_ptr().cast::<ibv_sge>();
        let send = SendWr::new(42, WrOpcode::RdmaWriteWithImm(7u32.to_be())).rdma(0x8000, 9);
        let result = send.post_stack(&mut entries, |wr, _| {
            assert_eq!(wr.sg_list, raw);
            assert_eq!(wr.num_sge, 2);
            assert!(wr.next.is_null());
            assert_eq!(unsafe { wr.__bindgen_anon_1.imm_data }, 7u32.to_be());
            assert_eq!(unsafe { wr.wr.rdma.remote_addr }, 0x8000);
            0
        });
        assert_eq!(result, (0, false));
    }

    #[test]
    fn send_union_fields_preserve_immediate_rdma_and_atomic_parameters() {
        let mut send = SendWr::new(1, WrOpcode::RdmaWriteWithImm(0x1234))
            .rdma(0x5678, 0x9abc)
            .flags(SendFlags::SIGNALED);
        let raw = send.build_raw();
        assert_eq!(raw.opcode, IBV_WR_RDMA_WRITE_WITH_IMM);
        unsafe {
            assert_eq!(raw.__bindgen_anon_1.imm_data, 0x1234);
            assert_eq!(raw.wr.rdma.remote_addr, 0x5678);
            assert_eq!(raw.wr.rdma.rkey, 0x9abc);
        }
        let mut atomic = SendWr::new(2, WrOpcode::AtomicCmpAndSwp).atomic(0x1000, 3, 4, 5);
        let raw = atomic.build_raw();
        unsafe {
            assert_eq!(raw.wr.atomic.remote_addr, 0x1000);
            assert_eq!(raw.wr.atomic.rkey, 3);
            assert_eq!(raw.wr.atomic.compare_add, 4);
            assert_eq!(raw.wr.atomic.swap, 5);
        }
    }

    #[test]
    fn send_union_fields_preserve_memory_window_parameters() {
        let mut mw = ibv_mw::default();
        let mut mr = ibv_mr::default();
        let mut bind = SendWr::new(3, WrOpcode::BindMw).bind_mw(
            &mut mw,
            11,
            &mut mr,
            0x2000,
            1024,
            IBV_ACCESS_REMOTE_WRITE,
        );
        let raw = bind.build_raw();
        let info = unsafe { raw.__bindgen_anon_2.bind_mw };
        assert_eq!(info.mw, &mut mw as *mut _);
        assert_eq!(info.rkey, 11);
        assert_eq!(info.bind_info.mr, &mut mr as *mut _);
        assert_eq!(info.bind_info.addr, 0x2000);
        assert_eq!(info.bind_info.length, 1024);
        assert_eq!(info.bind_info.mw_access_flags, IBV_ACCESS_REMOTE_WRITE);

        let mut invalidate = SendWr::new(4, WrOpcode::LocalInv).inv_rkey(11);
        let raw = invalidate.build_raw();
        assert_eq!(unsafe { raw.__bindgen_anon_1.invalidate_rkey }, 11);
    }
}
