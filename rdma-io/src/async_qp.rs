//! Legacy stand-alone atomic operations.
//!
//! Use [`crate::v3::QueuePair`] for SEND, RECV, READ and WRITE.

use futures::lock::Mutex;
use rdma_io_sys::*;

use crate::Result;
use crate::async_cq::AsyncCq;
use crate::cm::CmQueuePair;
use crate::error::from_ret;
use crate::mr::{OwnedMemoryRegion, RemoteMr};
use crate::wc::WorkCompletion;
use crate::wr::{SendFlags, SendWr, Sge, WrOpcode};

/// A CM-managed QP. Stand-alone atomics are serialized on a dedicated
/// send CQ.
pub struct AsyncQp {
    // IMPORTANT: field order = drop order. QP must die before CQs.
    qp: CmQueuePair,
    send_cq: Mutex<AsyncCq>,
    _recv_cq: AsyncCq,
}

impl AsyncQp {
    /// Create a new `AsyncQp` with separate send and recv CQs.
    pub fn new(qp: CmQueuePair, send_cq: AsyncCq, recv_cq: AsyncCq) -> Self {
        Self {
            qp,
            send_cq: Mutex::new(send_cq),
            _recv_cq: recv_cq,
        }
    }

    /// Access the raw QP pointer.
    pub fn as_raw(&self) -> *mut ibv_qp {
        self.qp.as_raw()
    }

    /// Transition the underlying QP to the ERROR state, flushing outstanding WRs.
    ///
    /// Used by teardown to guarantee the completion-drain barrier terminates:
    /// once in ERROR the NIC completes every posted WR as success or
    /// `IBV_WC_WR_FLUSH_ERR`. Idempotent.
    pub fn to_error(&self) -> Result<()> {
        self.qp.to_error()
    }

    async fn post_atomic(&self, wr: &mut SendWr) -> Result<WorkCompletion> {
        // Two waiters must never consume each other's completions.
        let cq = self.send_cq.lock().await;
        {
            let mut raw = wr.build_raw();
            let mut bad_wr: *mut ibv_send_wr = std::ptr::null_mut();
            from_ret(unsafe { rdma_wrap_ibv_post_send(self.qp.as_raw(), &mut raw, &mut bad_wr) })?;
        }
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
