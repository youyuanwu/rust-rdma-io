//! Serialize application posting and collect accepted WRITEs in order.

use std::io::{self, IoSlice};
use std::task::{Context, Poll};

use super::{Shared, Status};
use crate::v3::stream::{gather, post_error, ring::RingWrite};
use crate::v3::{PostError, RegisteredBuf, RemoteRegion, op};
use crate::{Error, Result};

impl<T> Shared<T> {
    // Keep the ledger exclusive across synchronous posting without holding
    // the state mutex over verbs. A racing head READ post also takes it.
    pub fn begin_post(&self, cx: &mut Context<'_>) -> Poll<io::Result<(T, usize)>> {
        let mut state = self.state.lock().unwrap();
        if state.status != Status::Active || state.sealed {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        let Some(tx) = state.tx.take() else {
            drop(state);
            cx.waker().wake_by_ref();
            return Poll::Pending;
        };
        Poll::Ready(Ok((tx, state.writes.len())))
    }

    pub fn post_write(
        &self,
        mut slot: RegisteredBuf,
        bufs: &[IoSlice<'_>],
        remote: RemoteRegion,
        wr: RingWrite,
    ) -> Result<()> {
        gather(&mut slot, bufs, wr.payload_len())?;
        let op = op::Write::with_imm(slot, remote, wr.offset(), wr.immediate());
        let key = match self.qp.try_submit_lane(&self.write_lane, op) {
            Ok(key) => key,
            // Roll back only this unposted record. Preserve accepted padding
            // and allow the receive side to finish draining.
            Err(PostError::Rejected(Error::ConnectionFault(_), _)) if self.qp.is_closing() => {
                return Err(Error::WouldBlock);
            }
            Err(error) => return Err(post_error(error)),
        };
        self.state.lock().unwrap().writes.push_back(key);
        Ok(())
    }

    pub fn end_post(
        &self,
        cx: &mut Context<'_>,
        tx: T,
        attempted: bool,
        wake: bool,
        result: Result<usize>,
    ) -> Poll<io::Result<usize>> {
        let mut state = self.state.lock().unwrap();
        state.tx = Some(tx);
        let pending = !state.writes.is_empty();
        let resume = std::mem::take(&mut state.waiting_for_tx);
        drop(state);
        if wake || resume {
            self.life.progress.wake();
        }
        match result {
            Ok(n) => Poll::Ready(Ok(n)),
            Err(Error::WouldBlock) if self.qp.is_closing() => {
                Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()))
            }
            Err(Error::WouldBlock) => {
                if attempted && !pending {
                    cx.waker().wake_by_ref();
                }
                Poll::Pending
            }
            Err(error) => {
                self.abort();
                Poll::Ready(Err(io::Error::other(error)))
            }
        }
    }

    pub fn poll_flush(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.writer.register(cx.waker());
        let state = self.state.lock().unwrap();
        if matches!(state.status, Status::Failed | Status::DrainingFailure) {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if state.writes.is_empty() {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }

    pub fn poll_close(&self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.writer.register(cx.waker());
        let mut state = self.state.lock().unwrap();
        if matches!(state.status, Status::Failed | Status::DrainingFailure) {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if state.fin_sent {
            return Poll::Ready(Ok(()));
        }
        if !state.sealed {
            state.sealed = true;
            drop(state);
            self.life.progress.wake();
        }
        Poll::Pending
    }

    pub fn collect_writes(&self, cx: &mut Context<'_>) -> Result<bool> {
        let mut state = self.state.lock().unwrap();
        if state.status == Status::Failed {
            return Err(Error::ConnectionFault("ring aborted"));
        }
        let mut more = false;
        // Release abandons the reader, unlike directional write shutdown.
        // Reclaim a bounded prefix each turn, including newly arrived records.
        if self.life.is_released() {
            if self.life.aborted() {
                return Err(Error::ConnectionFault("ring aborted during release"));
            }
            const DISCARD_BUDGET: usize = 32;
            state.sealed = true;
            let before = state.rx.head_bytes();
            let mut discarded = 0;
            while discarded < DISCARD_BUDGET && state.rx.discard_record() {
                discarded += 1;
            }
            if state.rx.head_bytes() != before {
                self.publish_head(&state.rx);
            }
            more = discarded == DISCARD_BUDGET;
        }
        let before = state.writes.len();
        while !state.writes.is_empty() {
            let Poll::Ready((result, _)) = self.write_lane.poll_front(&mut state.writes, cx) else {
                break;
            };
            result?;
        }
        // Admission and the sender ledger must both be quiescent before FIN.
        if state.sealed && state.tx.is_none() {
            state.waiting_for_tx = true;
        }
        let drained = state.sealed && state.tx.is_some() && state.writes.is_empty();
        let completed = state.writes.len() != before;
        drop(state);
        if more {
            cx.waker().wake_by_ref();
        }
        if completed {
            self.writer.wake();
        }
        Ok(drained)
    }
}
