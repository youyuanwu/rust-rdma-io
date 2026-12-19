//! Completion source — the single seam through which a transport acquires
//! work completions, independent of *how* they are produced.
//!
//! Legacy transports use a per-connection [`AsyncCq`] or a per-core busy-poll
//! driver that fills a per-direction inbox.
//!
//! # Why a source instead of the raw CQ
//!
//! Routing *all* completion access — data path, setup token/MW-bind drain, and
//! teardown drain — through one type means nothing calls `ibv_poll_cq`
//! directly, and CQ ownership is decoupled from the QP: the source owns the
//! [`AsyncCq`] (arm-park), so a future driver-owned shared CQ can outlive the
//! QP without breaking the verbs "destroy QP before its CQ" rule. The owning
//! transport preserves that rule by declaring the QP field *before* its
//! sources.

use std::task::{Context, Poll};

use std::future::poll_fn;
use std::sync::Arc;

use crate::Result;
use crate::async_cq::{AsyncCq, CqPollState};
use crate::conn_slot::{ConnSlot, Dir};
use crate::wc::WorkCompletion;

/// A single direction's completion stream. The transport still interprets the
/// [`WorkCompletion`]s it returns (Read-sentinel, immediate decode, tracker);
/// the source only *delivers* them.
pub enum CompletionSource {
    /// Owns a per-connection [`AsyncCq`] and its drain-after-arm state, and
    /// uses the arm-and-park pattern to sleep when the CQ is empty.
    ArmPark(ArmParkSource),
    /// Reads a per-direction inbox on an [`Arc<ConnSlot>`] filled by the
    /// per-core busy-poll [`CoreDriver`](crate::conn_slot); never touches a CQ
    /// (the driver is the sole reaper of the shared CQ, §5.1).
    Driver(DriverSource),
}

/// The arm-and-park completion source: a per-connection [`AsyncCq`] plus the
/// [`CqPollState`] that tracks its position in the arm → drain → wait loop.
pub struct ArmParkSource {
    cq: AsyncCq,
    state: CqPollState,
}

/// The busy-poll completion source: one direction of a shared [`ConnSlot`].
///
/// It never polls a CQ — the [`CoreDriver`](crate::conn_slot) reaps the shared
/// CQ and pushes completions into the slot's inbox; this source only drains
/// that inbox (register–check–recheck via the slot's `AtomicWaker`, §7.3).
pub struct DriverSource {
    slot: Arc<ConnSlot>,
    dir: Dir,
}

impl CompletionSource {
    /// Build an arm-and-park source that owns `cq`.
    pub fn arm_park(cq: AsyncCq) -> Self {
        Self::ArmPark(ArmParkSource {
            cq,
            state: CqPollState::default(),
        })
    }

    /// Build a busy-poll source that reads `dir`'s inbox on `slot`.
    pub fn driver(slot: Arc<ConnSlot>, dir: Dir) -> Self {
        Self::Driver(DriverSource { slot, dir })
    }

    /// The underlying [`CompletionQueue`] of an arm-park source, for creating the
    /// QP against it *after* the source owns the CQ — so setup can declare the
    /// sources before the QP and thus drop the QP before its CQs on a setup
    /// failure (the verbs "destroy QP before its CQ" order). Panics on a
    /// driver-fed source (its CQ is the driver's shared CQ, not owned here).
    pub(crate) fn arm_park_cq(&self) -> &Arc<crate::cq::CompletionQueue> {
        match self {
            Self::ArmPark(s) => s.cq.cq(),
            Self::Driver(_) => panic!("arm_park_cq() called on a driver-fed CompletionSource"),
        }
    }

    /// `Poll`-based acquire for the data path: returns `Ready(Ok(n))` with at
    /// least one completion, or registers the task waker and returns `Pending`.
    #[inline]
    pub fn poll_completions(
        &mut self,
        cx: &mut Context<'_>,
        wc_buf: &mut [WorkCompletion],
    ) -> Poll<Result<usize>> {
        match self {
            Self::ArmPark(s) => s.cq.poll_completions(cx, &mut s.state, wc_buf),
            Self::Driver(s) => s.slot.poll_inbox(s.dir, cx, wc_buf),
        }
    }

    /// Async acquire of at least one completion, used by connection setup
    /// (awaiting the peer's token Send). Self-contained arm-and-park loop;
    /// does not touch the data-path [`CqPollState`].
    pub async fn acquire(&mut self, wc_buf: &mut [WorkCompletion]) -> Result<usize> {
        match self {
            Self::ArmPark(s) => s.cq.poll(wc_buf).await,
            // Busy-poll setup awaits the slot inbox the driver fills (§6.1).
            Self::Driver(s) => {
                let slot = &s.slot;
                let dir = s.dir;
                poll_fn(|cx| slot.poll_inbox(dir, cx, wc_buf)).await
            }
        }
    }

    /// Synchronous, non-arming drain: a single `ibv_poll_cq`. Used by the
    /// teardown barrier, where the QP has already been forced to `ERROR` so the
    /// completions are present and no notification arming is needed.
    #[inline]
    pub fn try_drain(&mut self, wc_buf: &mut [WorkCompletion]) -> Result<usize> {
        match self {
            Self::ArmPark(s) => s.cq.cq().poll(wc_buf),
            // Busy-poll teardown is driver-mediated (§6.2); the transport must
            // never poll the shared CQ, so an arm-park-style teardown drain is a
            // no-op here.
            Self::Driver(_) => Ok(0),
        }
    }

    /// Arm the CQ notification, then poll once (non-blocking drain-after-arm).
    ///
    /// Used by opportunistic synchronous drains on the live data path (e.g.
    /// credit harvesting) that must keep the async notification armed so a
    /// later completion still wakes the parked reactor.
    #[inline]
    pub fn drain_once(&mut self, wc_buf: &mut [WorkCompletion]) -> Result<usize> {
        match self {
            Self::ArmPark(s) => {
                s.cq.cq().req_notify(false)?;
                s.cq.cq().poll(wc_buf)
            }
            // No arming for a driver-fed inbox; opportunistically take whatever
            // the driver has already delivered.
            Self::Driver(s) => Ok(s.slot.drain_inbox(s.dir, wc_buf)),
        }
    }
}
