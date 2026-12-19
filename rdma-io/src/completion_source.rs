//! Per-direction CQ and readiness state for the legacy transports.

use std::sync::Arc;
use std::task::{Context, Poll};

use crate::Result;
use crate::async_cq::{AsyncCq, CqPollState};
use crate::cq::CompletionQueue;
use crate::wc::WorkCompletion;

pub(crate) struct CompletionSource {
    cq: AsyncCq,
    state: CqPollState,
}

impl CompletionSource {
    pub(crate) fn new(ctx: Arc<crate::device::Context>, depth: i32) -> Result<Self> {
        Ok(Self {
            cq: AsyncCq::create_tokio(ctx, depth)?,
            state: CqPollState::default(),
        })
    }

    pub(crate) fn cq(&self) -> &Arc<CompletionQueue> {
        self.cq.cq()
    }

    pub(crate) fn poll_completions(
        &mut self,
        cx: &mut Context<'_>,
        wc_buf: &mut [WorkCompletion],
    ) -> Poll<Result<usize>> {
        self.cq.poll_completions(cx, &mut self.state, wc_buf)
    }

    /// Setup waits do not touch the data-path readiness state.
    pub(crate) async fn acquire(&self, wc_buf: &mut [WorkCompletion]) -> Result<usize> {
        self.cq.poll(wc_buf).await
    }

    pub(crate) fn try_drain(&self, wc_buf: &mut [WorkCompletion]) -> Result<usize> {
        self.cq().poll(wc_buf)
    }

    /// Credit harvesting must leave notifications armed for the parked reader.
    pub(crate) fn drain_once(&self, wc_buf: &mut [WorkCompletion]) -> Result<usize> {
        self.cq().req_notify(false)?;
        self.try_drain(wc_buf)
    }
}
