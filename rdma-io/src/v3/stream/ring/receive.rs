use std::collections::VecDeque;

use super::{
    RingWrite,
    wire::{check_capacity, check_credit_window},
};
use crate::v3::RecvEvent;
use crate::{Error, Result};

/// Sequence in one receive ring, independent of offset reuse and wire rollover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordId(u64);

struct Record {
    remaining: u16,
    span: u16,
    reposted: bool,
}

/// Ordered receive metadata only. Never contains a pointer or slice into
/// remotely writable storage.
pub struct ReceiveRing {
    capacity: usize,
    limit: usize,
    window: usize,
    max_read_records: usize,
    head: usize,
    used: usize,
    released: u64,
    records: VecDeque<Record>,
    next_read: usize,
    cursor: usize,
}

impl ReceiveRing {
    /// `window` is the agreed inbound credit count, not the total RQ depth.
    pub fn credit(capacity: usize, window: usize) -> Result<Self> {
        check_credit_window(capacity, window)?;
        Ok(Self::new(capacity, capacity, window, 1))
    }

    /// The read ring leaves a one-byte gap. Doorbell depth limits the
    /// posting pipeline, not the number of unread records.
    pub fn read(capacity: usize) -> Result<Self> {
        check_capacity(capacity, 1)?;
        // Bound the work under the stream lock even for a ring full of tiny writes.
        const MAX_READ_RECORDS: usize = 16;
        Ok(Self::new(
            capacity,
            capacity - 1,
            capacity - 1,
            MAX_READ_RECORDS,
        ))
    }

    fn new(capacity: usize, limit: usize, window: usize, max_read_records: usize) -> Self {
        Self {
            capacity,
            limit,
            window,
            max_read_records,
            head: 0,
            used: 0,
            released: 0,
            records: VecDeque::with_capacity(window),
            next_read: 0,
            cursor: 0,
        }
    }

    /// Validate an explicit RECV completion in posting order. Repost its
    /// notification buffer independently of any application read.
    pub fn on_write(&mut self, event: RecvEvent) -> Result<RecordId> {
        let RecvEvent::RemoteWrite { len, imm } = event else {
            return Err(Error::ConnectionFault("expected a ring WRITE_WITH_IMM"));
        };
        let write = RingWrite {
            offset: (imm >> 16) as usize,
            len: (imm & 0xffff) as usize,
        };
        if write.offset != (self.head + self.used) % self.capacity
            || write.len != len
            || len > self.capacity - write.offset
            || (len == 0 && write.offset == 0)
        {
            return Err(Error::ConnectionFault("invalid ring doorbell"));
        }
        let span = write.span(self.capacity);
        if span > self.limit - self.used || self.records.len() == self.window {
            return Err(Error::ConnectionFault("ring receive window exceeded"));
        }
        let seq = self
            .released
            .checked_add(self.records.len() as u64 + 1)
            .ok_or(Error::ConnectionFault("ring sequence exhausted"))?;
        self.records.push_back(Record {
            remaining: write.len as u16,
            span: u16::try_from(span).expect("bounded ring span"),
            reposted: false,
        });
        self.used += span;
        self.skip_padding();
        Ok(RecordId(seq))
    }

    /// Confirm that a replacement RECV was actually posted for this record.
    pub fn reposted(&mut self, id: RecordId) -> Result<()> {
        let record =
            id.0.checked_sub(self.released)
                .and_then(|distance| distance.checked_sub(1))
                .and_then(|index| usize::try_from(index).ok())
                .and_then(|index| self.records.get_mut(index))
                .filter(|r| !r.reposted)
                .ok_or_else(|| Error::InvalidArg("stale or duplicate ring repost".into()))?;
        record.reposted = true;
        self.release_prefix();
        Ok(())
    }

    /// Copy one validated prefix directly into the caller's private buffer.
    /// Read rings can combine adjacent records in one copy. Credit rings
    /// deliver at most one record per call.
    /// `copy` must fill the entire destination on success. An error leaves
    /// the cursor and returned capacity unchanged. No data is `WouldBlock`,
    /// not EOF; connection termination is observed separately.
    pub fn read_into(
        &mut self,
        dst: &mut [u8],
        copy: impl FnOnce(usize, &mut [u8]) -> Result<()>,
    ) -> Result<usize> {
        self.read_prefix(dst.len(), |offset, len| copy(offset, &mut dst[..len]))
    }

    // Let a ReadBuf initialize only the prefix about to be delivered.
    pub(in crate::v3::stream) fn read_prefix(
        &mut self,
        capacity: usize,
        copy: impl FnOnce(usize, usize) -> Result<()>,
    ) -> Result<usize> {
        if capacity == 0 {
            return Ok(0);
        }
        // Padding and an exact wrap both end the contiguous source range.
        let limit = capacity.min(self.capacity - self.cursor);
        let mut n = 0;
        for record in self
            .records
            .range(self.next_read..)
            .take(self.max_read_records)
        {
            if record.remaining == 0 {
                break;
            }
            n += usize::from(record.remaining).min(limit - n);
            if n == limit {
                break;
            }
        }
        if n == 0 {
            return Err(Error::WouldBlock);
        }

        copy(self.cursor, n)?;
        let mut left = n;
        while left != 0 {
            let record = &mut self.records[self.next_read];
            if left < usize::from(record.remaining) {
                self.cursor += left;
                record.remaining -= left as u16;
                break;
            }
            left -= usize::from(record.remaining);
            self.discard_record();
        }
        Ok(n)
    }

    /// Consume the unread suffix of one record without accessing its payload.
    /// Capacity still waits for a contiguous prefix of successful reposts.
    pub(in crate::v3::stream) fn discard_record(&mut self) -> bool {
        let Some(record) = self.records.get_mut(self.next_read) else {
            return false;
        };
        self.cursor = (self.cursor + usize::from(record.remaining)) % self.capacity;
        record.remaining = 0;
        self.next_read += 1;
        self.skip_padding();
        self.release_prefix();
        true
    }

    fn skip_padding(&mut self) {
        while self
            .records
            .get(self.next_read)
            .is_some_and(|r| r.remaining == 0)
        {
            self.cursor = 0;
            self.next_read += 1;
        }
    }

    fn release_prefix(&mut self) {
        while self.next_read > 0 && self.records[0].reposted {
            let record = self.records.pop_front().unwrap();
            self.next_read -= 1;
            let span = usize::from(record.span);
            self.used -= span;
            self.head = (self.head + span) % self.capacity;
            self.released += 1;
        }
    }

    /// Cumulative released records modulo 2^32 for credit-ring SEND_WITH_IMM.
    pub fn credits(&self) -> u32 {
        self.released as u32
    }

    /// Native-endian consumed byte offset for read-ring head publication.
    pub fn head_bytes(&self) -> [u8; 4] {
        (self.head as u32).to_ne_bytes()
    }
}
