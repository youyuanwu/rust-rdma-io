use std::collections::VecDeque;

use super::{RingWrite, wire::check_capacity};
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
    head: usize,
    used: usize,
    released: u64,
    reposts: u32,
    records: VecDeque<Record>,
    next_read: usize,
    cursor: usize,
}

impl ReceiveRing {
    /// The read ring leaves a one-byte gap. The sender enforces the agreed
    /// notification budget; the receiver validates against byte capacity.
    pub fn read(capacity: usize) -> Result<Self> {
        Self::with_recv_window(capacity, super::DEFAULT_RECV_PIPELINE)
    }

    pub(in crate::v3::stream) fn with_recv_window(capacity: usize, window: usize) -> Result<Self> {
        check_capacity(capacity)?;
        let mut records = VecDeque::new();
        records
            .try_reserve_exact(window.min(capacity - 1))
            .map_err(|err| Error::InvalidArg(format!("cannot allocate receive metadata: {err}")))?;
        Ok(Self {
            capacity,
            head: 0,
            used: 0,
            released: 0,
            reposts: 0,
            records,
            next_read: 0,
            cursor: 0,
        })
    }

    /// Validate an explicit RECV completion in posting order. Repost its
    /// notification buffer independently of any application read.
    pub fn on_write(&mut self, event: RecvEvent) -> Result<RecordId> {
        let RecvEvent::RemoteWrite { len, imm } = event else {
            return Err(Error::ConnectionFault("expected a ring WRITE_WITH_IMM"));
        };
        let write = RingWrite {
            offset: imm as usize,
            len,
        };
        if write.offset != (self.head + self.used) % self.capacity
            || len > self.capacity - write.offset
            || (len == 0 && write.offset == 0)
        {
            return Err(Error::ConnectionFault("invalid ring doorbell"));
        }
        let span = write.span(self.capacity);
        let record_span = u16::try_from(span)
            .map_err(|_| Error::ConnectionFault("oversized ring data or padding"))?;
        if span >= self.capacity - self.used {
            return Err(Error::ConnectionFault("ring receive window exceeded"));
        }
        let seq = self
            .released
            .checked_add(self.records.len() as u64 + 1)
            .ok_or(Error::ConnectionFault("ring sequence exhausted"))?;
        // Reposts can outpace reads. Double on demand, up to one record per usable byte.
        let count = self.records.len();
        if count == self.records.capacity() {
            let additional = count.min(self.capacity - 1 - count);
            self.records
                .try_reserve_exact(additional)
                .map_err(|_| Error::ConnectionFault("cannot grow receive metadata"))?;
        }
        self.records.push_back(Record {
            remaining: write.len as u16,
            span: record_span,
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
        self.reposts = self.reposts.wrapping_add(1);
        self.release_prefix();
        Ok(())
    }

    /// Copy one validated prefix directly into the caller's private buffer.
    /// A copy can combine contiguous records. Each record
    /// returns capacity only after its last byte is consumed and its RECV reposted.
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
        // Bound the work under the stream lock even for a ring full of tiny writes.
        const MAX_READ_RECORDS: usize = 16;
        // Padding and an exact wrap both end the contiguous source range.
        let limit = capacity.min(self.capacity - self.cursor);
        let mut n = 0;
        for record in self.records.range(self.next_read..).take(MAX_READ_RECORDS) {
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

    /// Successful notification replacements, independent of byte consumption.
    pub fn reposts(&self) -> u32 {
        self.reposts
    }

    /// Native-endian consumed byte offset for read-ring head publication.
    pub fn head_bytes(&self) -> [u8; 4] {
        (self.head as u32).to_ne_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_reservation_tracks_the_window_not_the_payload_ring() {
        for capacity in [128 * 1024, 512 * 1024] {
            let mut rx = ReceiveRing::read(capacity).unwrap();
            for imm in 0..1024 {
                let id = rx.on_write(RecvEvent::RemoteWrite { imm, len: 1 }).unwrap();
                rx.reposted(id).unwrap();
                assert!(rx.discard_record());
            }
            assert_eq!(rx.records.capacity(), super::super::DEFAULT_RECV_PIPELINE);
        }
        let small = ReceiveRing::with_recv_window(8, 128).unwrap();
        assert_eq!(small.records.capacity(), 7);
    }

    #[test]
    fn growth_preserves_wrapped_records_and_delayed_repost_ids() {
        let mut rx = ReceiveRing::with_recv_window(18, 3).unwrap();
        assert_eq!(rx.records.capacity(), 3);
        let byte = |imm| RecvEvent::RemoteWrite { imm, len: 1 };
        for offset in 0..2 {
            let id = rx.on_write(byte(offset)).unwrap();
            rx.reposted(id).unwrap();
            assert!(rx.discard_record());
        }

        let pending = rx.on_write(byte(2)).unwrap();
        for offset in (3..18).chain([0]) {
            let id = rx.on_write(byte(offset)).unwrap();
            rx.reposted(id).unwrap();
        }
        assert_eq!(rx.records.capacity(), 17);
        assert!(rx.on_write(byte(1)).is_err());
        for expected in [(2, 16), (0, 1)] {
            rx.read_prefix(18, |offset, len| {
                assert_eq!((offset, len), expected);
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(rx.head_bytes(), 2u32.to_ne_bytes());
        rx.reposted(pending).unwrap();
        assert_eq!(rx.head_bytes(), 1u32.to_ne_bytes());
        assert_eq!(rx.reposts(), 19);
        assert!(rx.reposted(pending).is_err());
        assert!(rx.on_write(byte(1)).is_ok());
    }
}
