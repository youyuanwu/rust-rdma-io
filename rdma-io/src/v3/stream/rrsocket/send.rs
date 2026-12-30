use std::collections::VecDeque;
use std::ops::Range;

use super::wire::{SGE_BYTES, decode_sge};
use super::{Credit, Peer};
use crate::v3::{RemoteAccess, RemoteRegion};
use crate::{Error, Result};

pub(super) const LOW_WATER: usize = 2048;
const MAX_TRANSFER: usize = 65536;

/// One DATA WRITE. `source` indexes the logical concatenation of the
/// caller's buffers. The second local range is empty unless storage wraps.
#[derive(Debug, PartialEq, Eq)]
pub struct DataWrite {
    /// Byte range in the concatenated application input.
    pub source: Range<usize>,
    /// Source ranges in registered send storage, split at wraparound.
    pub local: [Range<usize>; 2],
    /// Peer-advertised writable region for this transfer.
    pub remote: RemoteRegion,
    /// Destination byte offset within the remote region.
    pub offset: usize,
}

impl DataWrite {
    /// Raw immediate bits, not a remote offset.
    pub fn immediate(&self) -> u32 {
        (self.source.len() as u32).to_be()
    }
}

/// Report any accepted prefix to the caller even on a later posting fault.
/// Only `WouldBlock` with no accepted bytes permits retrying the entire input.
#[derive(Debug)]
pub struct WriteError {
    /// Prefix length in bytes already accepted and not to be resubmitted.
    pub accepted: usize,
    /// Reason the remaining input could not be posted.
    pub error: Error,
}

/// Independent DATA SQ, local byte, peer credit and target-slot budgets.
pub struct SendWindow {
    capacity: usize,
    free: usize,
    tail: usize,
    depth: usize,
    inflight: VecDeque<usize>,
    window: u16,
    sent: u16,
    limit: u16,
    targets: [Option<RemoteRegion>; 2],
    current: usize,
    offset: usize,
    next_slot: usize,
    failed: bool,
}

impl SendWindow {
    /// `data_depth` excludes SQ entries reserved for feedback and shutdown.
    pub fn new(peer: Peer, capacity: usize, data_depth: u16) -> Result<Self> {
        if capacity < LOW_WATER
            || data_depth == 0
            || peer.credits == 0
            || peer.first_half.access() != RemoteAccess::Write
        {
            return Err(Error::InvalidArg("invalid rrsocket send limits".into()));
        }
        Ok(Self {
            capacity,
            free: capacity,
            tail: 0,
            depth: data_depth.into(),
            inflight: VecDeque::with_capacity(data_depth.into()),
            window: peer.credits,
            sent: 0,
            limit: peer.credits,
            targets: [Some(peer.first_half), None],
            current: 0,
            offset: 0,
            next_slot: 1,
            failed: false,
        })
    }

    /// Apply an ordered SGL. For a descriptor, copy from the indicated byte
    /// offset in our local table. Neither limit changes if validation fails.
    pub fn on_credit(
        &mut self,
        credit: Credit,
        copy: impl FnOnce(usize, &mut [u8; SGE_BYTES]) -> Result<()>,
    ) -> Result<()> {
        let outstanding = self.sent.wrapping_sub(self.limit.wrapping_sub(self.window));
        if credit.limit.wrapping_sub(self.limit) > outstanding {
            return Err(Error::ConnectionFault(
                "rrsocket credit exceeds outstanding DATA",
            ));
        }
        if credit.descriptor {
            if self.targets[self.next_slot].is_some() {
                return Err(Error::ConnectionFault("rrsocket target still in use"));
            }
            let mut bytes = [0; SGE_BYTES];
            copy(self.next_slot * SGE_BYTES, &mut bytes)?;
            let grant = decode_sge(bytes, cfg!(target_endian = "big"))?;
            self.targets[self.next_slot] = Some(grant);
            self.next_slot ^= 1;
        }
        self.limit = credit.limit;
        Ok(())
    }

    /// Retire one successful DATA completion in posting order, after its
    /// local DMA leases have been released. This returns no peer credits.
    pub fn completed(&mut self) -> Result<()> {
        let len = self.inflight.pop_front().ok_or(Error::ConnectionFault(
            "unexpected rrsocket DATA completion",
        ))?;
        self.free += len;
        Ok(())
    }

    /// Drive one scalar or vectored write call. The callback must retain
    /// accepted operations and only use `WouldBlock` for a confirmed non-post.
    pub fn try_write(
        &mut self,
        requested: usize,
        mut post: impl FnMut(DataWrite) -> Result<()>,
    ) -> std::result::Result<usize, WriteError> {
        if self.failed {
            return Err(WriteError {
                accepted: 0,
                error: Error::ConnectionFault("rrsocket sender failed"),
            });
        }
        let mut accepted = 0;
        let mut step = LOW_WATER;
        while accepted < requested
            && self.free >= LOW_WATER
            && self.inflight.len() < self.depth
            && self.sent != self.limit
        {
            let Some(remote) = self.targets[self.current] else {
                break;
            };
            let left = requested - accepted;
            let len = left
                .min(step)
                .min(self.free)
                .min(remote.capacity() - self.offset);
            let first = len.min(self.capacity - self.tail);
            let write = DataWrite {
                source: accepted..accepted + len,
                local: [self.tail..self.tail + first, 0..len - first],
                remote,
                offset: self.offset,
            };
            match post(write) {
                Ok(()) => {}
                Err(Error::WouldBlock) => break,
                Err(error) => {
                    self.failed = true;
                    return Err(WriteError { accepted, error });
                }
            }
            accepted += len;
            self.sent = self.sent.wrapping_add(1);
            self.inflight.push_back(len);
            self.free -= len;
            self.tail = if self.tail + first == self.capacity {
                len - first
            } else {
                self.tail + first
            };
            self.offset += len;
            if self.offset == remote.capacity() {
                self.targets[self.current] = None;
                self.current ^= 1;
                self.offset = 0;
            }
            // Grow based on the input before local/remote clipping, as in rsend.
            if step < left {
                step = (step * 2).min(MAX_TRANSFER);
            }
        }
        if accepted == 0 && requested != 0 {
            Err(WriteError {
                accepted,
                error: Error::WouldBlock,
            })
        } else {
            Ok(accepted)
        }
    }
}
