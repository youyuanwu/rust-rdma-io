//! Legacy transport posting and stand-alone atomic operations.
//!
//! Use [`crate::v3::QueuePair`] for SEND, RECV, READ and WRITE.

use std::sync::Arc;

use futures::lock::Mutex;
use rdma_io_sys::*;

use crate::Result;
use crate::async_cq::AsyncCq;
use crate::cm::CmQueuePair;
use crate::conn_slot::{ConnSlot, Dir};
use crate::error::from_ret;
use crate::mr::{OwnedMemoryRegion, RemoteMr};
use crate::wc::WorkCompletion;
use crate::wr::{RecvWr, SendFlags, SendWr, Sge, WrOpcode};

/// A CM-managed QP. Stand-alone atomics are serialized on a dedicated
/// send CQ. Legacy transports own their CQs separately and use only
/// the posting path.
pub struct AsyncQp {
    // IMPORTANT: field order = drop order. QP must die before CQs.
    qp: CmQueuePair,
    send_cq: Option<Mutex<AsyncCq>>,
    _recv_cq: Option<AsyncCq>,
    /// Busy-poll WR accounting (§6.2). When set, every successful post
    /// increments the slot's outstanding-WR counter for that direction; the
    /// [`CoreDriver`](crate::core_driver) decrements it on each reaped CQE. The
    /// teardown barrier drains to zero before destroying the QP. `None` for the
    /// arm-park path (its teardown drains its own CQ against exact counts).
    accounting: Option<Arc<ConnSlot>>,
}

impl AsyncQp {
    /// Create a new `AsyncQp` with separate send and recv CQs.
    pub fn new(qp: CmQueuePair, send_cq: AsyncCq, recv_cq: AsyncCq) -> Self {
        Self {
            qp,
            send_cq: Some(Mutex::new(send_cq)),
            _recv_cq: Some(recv_cq),
            accounting: None,
        }
    }

    /// The transport owns both queues through its completion sources.
    pub(crate) fn new_poster(qp: CmQueuePair) -> Self {
        Self {
            qp,
            send_cq: None,
            _recv_cq: None,
            accounting: None,
        }
    }

    /// Attach a busy-poll [`ConnSlot`] so every subsequent successful post is
    /// counted for the teardown barrier (§6.2). Must be called before the first
    /// post; no-op accounting (arm-park) simply never calls this.
    pub(crate) fn set_accounting(&mut self, slot: Arc<ConnSlot>) {
        self.accounting = Some(slot);
    }

    /// Access the raw QP pointer.
    pub fn as_raw(&self) -> *mut ibv_qp {
        self.qp.as_raw()
    }

    /// The QP number assigned by the HCA.
    ///
    /// Used by the busy-poll [`CoreDriver`](crate::core_driver) to register the
    /// connection's routing key before any WR is posted.
    pub fn qp_num(&self) -> u32 {
        self.qp.qp_num()
    }

    /// Transition the underlying QP to the ERROR state, flushing outstanding WRs.
    ///
    /// Used by teardown to guarantee the completion-drain barrier terminates:
    /// once in ERROR the NIC completes every posted WR as success or
    /// `IBV_WC_WR_FLUSH_ERR`. Idempotent.
    pub fn to_error(&self) -> Result<()> {
        self.qp.to_error()
    }

    // --- Post helpers (pub(crate) for use by ring transport) ---

    /// Post an arbitrary send WR to the QP.
    pub(crate) fn post_send_wr(&self, wr: &mut SendWr) -> Result<()> {
        let mut raw = wr.build_raw();
        let mut bad_wr: *mut ibv_send_wr = std::ptr::null_mut();
        from_ret(unsafe { rdma_wrap_ibv_post_send(self.qp.as_raw(), &mut raw, &mut bad_wr) })?;
        if let Some(slot) = &self.accounting {
            slot.inc_posted(Dir::Send);
        }
        Ok(())
    }

    /// Post an arbitrary recv WR to the QP.
    pub(crate) fn post_recv_wr(&self, wr: &mut RecvWr) -> Result<()> {
        let mut raw = wr.build_raw();
        let mut bad_wr: *mut ibv_recv_wr = std::ptr::null_mut();
        from_ret(unsafe { rdma_wrap_ibv_post_recv(self.qp.as_raw(), &mut raw, &mut bad_wr) })?;
        if let Some(slot) = &self.accounting {
            slot.inc_posted(Dir::Recv);
        }
        Ok(())
    }

    // --- Fire-and-forget post methods ---

    /// Post a SEND without waiting for completion.
    ///
    /// Used by poll-based `AsyncWrite` which separates post from completion polling.
    pub(crate) fn post_send_signaled(
        &self,
        mr: &OwnedMemoryRegion,
        offset: usize,
        length: usize,
        wr_id: u64,
    ) -> Result<()> {
        let sge = Sge::new(
            unsafe { (*mr.as_raw()).addr as u64 } + offset as u64,
            length as u32,
            mr.lkey(),
        );
        let mut wr = SendWr::new(wr_id, WrOpcode::Send)
            .flags(SendFlags::SIGNALED)
            .sg(sge);
        self.post_send_wr(&mut wr)
    }

    /// Post a RECV buffer without waiting for completion.
    ///
    /// Used by `AsyncRdmaStream` to pre-post recv buffers and re-post
    /// after consuming a recv completion.
    pub(crate) fn post_recv_buffer(&self, mr: &OwnedMemoryRegion, wr_id: u64) -> Result<()> {
        let sge = Sge::new(
            unsafe { (*mr.as_raw()).addr as u64 },
            mr.as_slice().len() as u32,
            mr.lkey(),
        );
        let mut wr = RecvWr::new(wr_id).sg(sge);
        self.post_recv_wr(&mut wr)
    }

    async fn post_atomic(&self, wr: &mut SendWr) -> Result<WorkCompletion> {
        // Two waiters must never consume each other's completions.
        let cq = self
            .send_cq
            .as_ref()
            .expect("atomic QP owns its send CQ")
            .lock()
            .await;
        self.post_send_wr(wr)?;
        let mut wc = [WorkCompletion::default()];
        loop {
            cq.poll(&mut wc).await?;
            if wc[0].wr_id() == wr.wr_id {
                return Ok(wc[0]);
            }
            tracing::warn!(
                expected = wr.wr_id,
                actual = wc[0].wr_id(),
                "unexpected atomic completion"
            );
        }
    }

    /// Atomic Compare-and-Swap on a remote 8-byte value.
    ///
    /// Atomically: if `*remote == compare`, set `*remote = swap`.
    /// The original remote value is written to `result_mr` at `result_offset`.
    /// The result buffer must be at least 8 bytes at the given offset.
    #[allow(clippy::too_many_arguments)]
    pub async fn compare_and_swap(
        &self,
        result_mr: &OwnedMemoryRegion,
        result_offset: usize,
        remote: &RemoteMr,
        remote_offset: u64,
        compare: u64,
        swap: u64,
        wr_id: u64,
    ) -> Result<WorkCompletion> {
        let sge = Sge::new(result_mr.addr() + result_offset as u64, 8, result_mr.lkey());
        let mut wr = SendWr::new(wr_id, WrOpcode::AtomicCmpAndSwp)
            .flags(SendFlags::SIGNALED)
            .sg(sge)
            .atomic(remote.addr + remote_offset, remote.rkey, compare, swap);
        self.post_atomic(&mut wr).await
    }

    /// Atomic Fetch-and-Add on a remote 8-byte value.
    ///
    /// Atomically: `old = *remote; *remote += add_value; return old`.
    /// The original remote value is written to `result_mr` at `result_offset`.
    /// The result buffer must be at least 8 bytes at the given offset.
    pub async fn fetch_and_add(
        &self,
        result_mr: &OwnedMemoryRegion,
        result_offset: usize,
        remote: &RemoteMr,
        remote_offset: u64,
        add_value: u64,
        wr_id: u64,
    ) -> Result<WorkCompletion> {
        let sge = Sge::new(result_mr.addr() + result_offset as u64, 8, result_mr.lkey());
        let mut wr = SendWr::new(wr_id, WrOpcode::AtomicFetchAndAdd)
            .flags(SendFlags::SIGNALED)
            .sg(sge)
            .atomic(remote.addr + remote_offset, remote.rkey, add_value, 0);
        self.post_atomic(&mut wr).await
    }
}
