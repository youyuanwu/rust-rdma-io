use std::collections::VecDeque;

use super::RingWrite;
use crate::{Error, Result};

/// Remote occupancy, independent of local SEND queue completions.
pub(super) struct Ledger {
    capacity: usize,
    head: usize,
    used: usize,
    spans: VecDeque<u16>,
}

impl Ledger {
    pub(super) fn new(capacity: usize, records: usize) -> Self {
        Self {
            capacity,
            head: 0,
            used: 0,
            spans: VecDeque::with_capacity(records),
        }
    }

    fn tail(&self) -> usize {
        (self.head + self.used) % self.capacity
    }

    pub(super) fn suffix(&self) -> usize {
        self.capacity - self.tail()
    }

    pub(super) fn used(&self) -> usize {
        self.used
    }

    pub(super) fn free(&self) -> usize {
        self.capacity - self.used
    }

    pub(super) fn outstanding(&self) -> usize {
        self.spans.len()
    }

    /// The read ring leaves a gap, so an unchanged head releases nothing.
    pub(super) fn records_to_head(&self, head: u32) -> Result<usize> {
        let head = head as usize;
        if head >= self.capacity {
            return Err(Error::ConnectionFault("head outside read ring"));
        }
        let distance = (head + self.capacity - self.head) % self.capacity;
        let mut advanced = 0;
        let mut count = 0;
        for span in &self.spans {
            if advanced >= distance {
                break;
            }
            advanced += usize::from(*span);
            count += 1;
        }
        if advanced != distance {
            return Err(Error::ConnectionFault(
                "head is not a posted record boundary",
            ));
        }
        Ok(count)
    }

    pub(super) fn release(&mut self, count: usize) {
        let bytes: usize = self.spans.drain(..count).map(usize::from).sum();
        self.used -= bytes;
        self.head = (self.head + bytes) % self.capacity;
    }

    // Exclusive access serializes reservation, posting and peer advances.
    // Charge each WR separately: accepted padding survives a blocked data WR.
    pub(super) fn post(
        &mut self,
        len: usize,
        padding: usize,
        mut post: impl FnMut(RingWrite) -> Result<()>,
    ) -> Result<usize> {
        if padding != 0 {
            self.post_one(0, &mut post)?;
        }
        self.post_one(len, &mut post)?;
        Ok(len)
    }

    fn post_one(
        &mut self,
        len: usize,
        post: &mut impl FnMut(RingWrite) -> Result<()>,
    ) -> Result<()> {
        let write = RingWrite {
            offset: self.tail(),
            len,
        };
        let span = write.span(self.capacity);
        // Padding is shorter than the data record that would cross the end.
        self.spans
            .push_back(u16::try_from(span).expect("bounded ring span"));
        self.used += span;
        let result = post(write);
        if matches!(result, Err(Error::WouldBlock)) {
            self.spans.pop_back();
            self.used -= span;
        }
        result
    }
}
