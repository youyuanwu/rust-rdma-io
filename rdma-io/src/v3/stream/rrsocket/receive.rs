use std::collections::VecDeque;

use super::wire::{MAX_DATA, SGE_BYTES, encode_sge};
use super::{Credit, Peer, TABLE_BYTES, receive_half};
use crate::v3::{RemoteAccess, RemoteRegion};
use crate::{Error, Result};

/// Local identity, independent of the wrapping wire sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordId(u64);

struct Record {
    span: u32,
    remaining: u32,
    reposted: bool,
}

/// One SGL WRITE_WITH_IMM to the peer's table. No descriptor means a
/// zero-byte WRITE at offset zero, without rotating the table slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreditWrite {
    /// Peer's remote scatter-gather table.
    pub table: RemoteRegion,
    /// Byte offset into the peer's table, zero for a credit-only update.
    pub offset: usize,
    /// Encoded descriptor of a reusable receive half, if one is available.
    pub descriptor: Option<[u8; SGE_BYTES]>,
    /// Raw WRITE_WITH_IMM bits carrying the updated DATA credit limit.
    pub immediate: u32,
}

/// Inbound DATA metadata and outbound credit updates. No DMA memory is
/// borrowed; the caller provides a checked copy operation for reads.
pub struct ReceiveWindow {
    receive: RemoteRegion,
    table: RemoteRegion,
    peer_big_endian: bool,
    window: u16,
    records: VecDeque<Record>,
    next_read: usize,
    cursor: usize,
    released: u64,
    advertised: u16,
    granted: usize,
    reusable: usize,
    next_slot: usize,
}

impl ReceiveWindow {
    /// Use the same full local buffer and advertised DATA window as in CM,
    /// excluding any additional physical receive slots.
    pub fn new(receive: RemoteRegion, window: u16, peer: Peer) -> Result<Self> {
        let half = receive_half(receive, window)? as usize;
        if peer.table.access() != RemoteAccess::Write || peer.table.capacity() != TABLE_BYTES {
            return Err(Error::InvalidArg("invalid rrsocket peer table".into()));
        }
        Ok(Self {
            receive,
            table: peer.table,
            peer_big_endian: peer.big_endian,
            window,
            records: VecDeque::with_capacity(window.into()),
            next_read: 0,
            cursor: 0,
            released: 0,
            advertised: 0,
            granted: half,
            reusable: half,
            next_slot: 1,
        })
    }

    fn pending(&self) -> u16 {
        (self.released as u16).wrapping_sub(self.advertised)
    }

    /// Accept a decoded DATA notification in receive order. The peer cannot
    /// use locally released credits or bytes until an SGL was posted.
    pub fn on_data(&mut self, len: usize) -> Result<RecordId> {
        let half = self.receive.capacity() / 2;
        // Any grant beyond the current one is an untouched full half.
        let contiguous = if self.granted > half {
            self.granted - half
        } else {
            self.granted
        };
        if len == 0
            || len > MAX_DATA
            || len > contiguous
            || self.records.len() + usize::from(self.pending()) >= usize::from(self.window)
        {
            return Err(Error::ConnectionFault(
                "rrsocket DATA exceeds grant or credit window",
            ));
        }
        let id = self
            .released
            .checked_add(self.records.len() as u64 + 1)
            .ok_or(Error::ConnectionFault(
                "rrsocket receive sequence exhausted",
            ))?;
        self.records.push_back(Record {
            span: len as u32,
            remaining: len as u32,
            reposted: false,
        });
        self.granted -= len;
        Ok(RecordId(id))
    }

    /// Record successful replacement of this notification's receive WR.
    pub fn reposted(&mut self, id: RecordId) -> Result<()> {
        let record =
            id.0.checked_sub(self.released)
                .and_then(|distance| distance.checked_sub(1))
                .and_then(|index| usize::try_from(index).ok())
                .and_then(|index| self.records.get_mut(index))
                .filter(|record| !record.reposted)
                .ok_or_else(|| Error::InvalidArg("stale or duplicate rrsocket repost".into()))?;
        record.reposted = true;
        self.release_prefix();
        Ok(())
    }

    /// Copy one physically contiguous prefix. Failed copies consume nothing.
    pub fn read_prefix(
        &mut self,
        capacity: usize,
        copy: impl FnOnce(usize, usize) -> Result<()>,
    ) -> Result<usize> {
        if capacity == 0 {
            return Ok(0);
        }
        let limit = capacity.min(self.receive.capacity() - self.cursor);
        let mut len = 0;
        for record in self.records.range(self.next_read..).take(16) {
            len += (record.remaining as usize).min(limit - len);
            if len == limit {
                break;
            }
        }
        if len == 0 {
            return Err(Error::WouldBlock);
        }
        copy(self.cursor, len)?;
        self.cursor = (self.cursor + len) % self.receive.capacity();
        let mut left = len;
        while left > 0 {
            let record = &mut self.records[self.next_read];
            let n = left.min(record.remaining as usize);
            left -= n;
            record.remaining -= n as u32;
            if record.remaining == 0 {
                self.next_read += 1;
            }
        }
        self.release_prefix();
        Ok(len)
    }

    fn release_prefix(&mut self) {
        while self.next_read != 0 && self.records[0].reposted {
            let record = self.records.pop_front().unwrap();
            self.next_read -= 1;
            self.released += 1;
            // No record straddles a half, so a partial read cannot finish one.
            self.reusable += record.span as usize;
        }
    }

    /// Post at most one update, including the initial second half. Call
    /// again while control slots are available. Only success commits a grant.
    pub fn try_update(&mut self, post: impl FnOnce(CreditWrite) -> Result<()>) -> Result<bool> {
        let Some((write, consumed)) = self.next_update() else {
            return Ok(false);
        };
        post(write)?;
        self.commit_update(write, consumed);
        Ok(true)
    }

    pub(super) fn next_update(&self) -> Option<(CreditWrite, u16)> {
        let half = self.receive.capacity() / 2;
        let (offset, descriptor) = if self.reusable >= half {
            let addr = self.receive.addr() + (self.next_slot * half) as u64;
            let bytes = encode_sge(addr, self.receive.rkey(), half as u32, self.peer_big_endian);
            (self.next_slot * SGE_BYTES, Some(bytes))
        } else if self.pending() >= (self.window / 2).max(1) {
            (0, None)
        } else {
            return None;
        };
        let consumed = self.released as u16;
        Some((
            CreditWrite {
                table: self.table,
                offset,
                descriptor,
                immediate: Credit::immediate(consumed, self.window),
            },
            consumed,
        ))
    }

    // The driver is the sole publisher. Reads during posting can release
    // additional records; charge only the snapshot that went on the wire.
    pub(super) fn commit_update(&mut self, write: CreditWrite, consumed: u16) {
        self.advertised = consumed;
        if write.descriptor.is_some() {
            let half = self.receive.capacity() / 2;
            self.granted += half;
            self.reusable -= half;
            self.next_slot ^= 1;
        }
    }
}
