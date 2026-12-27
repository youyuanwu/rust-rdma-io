use std::collections::VecDeque;

use super::{
    RingWrite,
    wire::{check_capacity, check_credit_window},
};
use crate::v3::RecvEvent;
use crate::{Error, Result};

/// Remote occupancy, independent of local SEND queue completions.
struct Ledger {
    capacity: usize,
    head: usize,
    used: usize,
    spans: VecDeque<u16>,
}

impl Ledger {
    fn new(capacity: usize, records: usize) -> Self {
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

    fn release(&mut self, count: usize) {
        let bytes: usize = self.spans.drain(..count).map(usize::from).sum();
        self.used -= bytes;
        self.head = (self.head + bytes) % self.capacity;
    }

    // Exclusive access serializes reservation, posting and peer advances.
    // Charge each WR separately: accepted padding survives a blocked data WR.
    fn post(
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

/// Credit-ring sender. Credits count records, not bytes.
pub struct CreditWindow {
    ledger: Ledger,
    window: usize,
    returned: u32,
}

impl CreditWindow {
    /// `window` is agreed out of band, not inferred from the ring token.
    pub fn new(capacity: usize, window: usize) -> Result<Self> {
        check_credit_window(capacity, window)?;
        Ok(Self {
            ledger: Ledger::new(capacity, window),
            window,
            returned: 0,
        })
    }

    /// Post a prefix synchronously, with a padding WR first when necessary.
    /// `post` must retain each accepted ticket and return `WouldBlock` only
    /// for a confirmed unposted WR. Never retry an ambiguous posting fault.
    pub fn try_write(
        &mut self,
        requested: usize,
        post: impl FnMut(RingWrite) -> Result<()>,
    ) -> Result<usize> {
        if requested == 0 {
            return Ok(0);
        }
        let credits = self.window - self.ledger.spans.len();
        let free = self.ledger.capacity - self.ledger.used;
        if credits == 0 || free == 0 {
            return Err(Error::WouldBlock);
        }
        let len = requested.min(u16::MAX as usize).min(free);
        let suffix = self.ledger.capacity - self.ledger.tail();
        if len > suffix && credits >= 2 && suffix + len <= free {
            self.ledger.post(len, suffix, post)
        } else {
            self.ledger.post(len.min(suffix), 0, post)
        }
    }

    /// Apply a cumulative SEND_WITH_IMM only after reposting its receive.
    pub fn on_credit(&mut self, event: RecvEvent) -> Result<()> {
        let RecvEvent::Message {
            len: 0,
            imm: Some(count),
        } = event
        else {
            return Err(Error::ConnectionFault("expected a payload-free credit"));
        };
        let delta = count.wrapping_sub(self.returned) as usize;
        if delta > self.ledger.spans.len() {
            return Err(Error::ConnectionFault("credit exceeds outstanding records"));
        }
        self.ledger.release(delta);
        self.returned = count;
        Ok(())
    }
}

/// Read-ring sender. Only the consumed head is read, never the payload.
pub struct ReadWindow {
    ledger: Ledger,
    pipeline: usize,
    threshold: usize,
    refresh: bool,
    reading: bool,
}

impl ReadWindow {
    /// Reserve a one-byte gap plus `threshold` bytes. The pipeline must
    /// accommodate a padding WR, a data WR and a proactive READ.
    pub fn new(capacity: usize, pipeline: usize, threshold: usize) -> Result<Self> {
        check_capacity(capacity, 1)?;
        if pipeline < 3 || threshold >= capacity - 1 {
            return Err(Error::InvalidArg("invalid read-ring limits".into()));
        }
        Ok(Self {
            ledger: Ledger::new(capacity, capacity - 1 - threshold),
            pipeline,
            threshold,
            refresh: false,
            reading: false,
        })
    }

    /// `writes_in_flight` counts locally outstanding data and padding WRs.
    /// Use the same posting contract as [`CreditWindow::try_write`]. Check
    /// [`Self::needs_head_read`] after success as well as backpressure.
    pub fn try_write(
        &mut self,
        requested: usize,
        writes_in_flight: usize,
        post: impl FnMut(RingWrite) -> Result<()>,
    ) -> Result<usize> {
        if requested == 0 {
            return Ok(0);
        }
        let limit = self.ledger.capacity - 1 - self.threshold;
        let len = requested.min(u16::MAX as usize).min(limit);
        let suffix = self.ledger.capacity - self.ledger.tail();
        let padding = if len > suffix { suffix } else { 0 };
        // A larger wrapped prefix could never fit, even after a full drain.
        let len = len.min(limit - padding);
        if writes_in_flight.saturating_add(usize::from(self.reading)) > self.pipeline - 3
            || padding + len > limit - self.ledger.used
        {
            self.refresh = !self.reading;
            return Err(Error::WouldBlock);
        }
        self.ledger.post(len, padding, post)?;
        if !self.reading && limit - self.ledger.used < 2 * len {
            self.refresh = true;
        }
        Ok(len)
    }

    /// A blocked writer needs a heartbeat even when byte space remains.
    pub fn needs_head_read(&self) -> bool {
        self.refresh && !self.reading
    }

    /// Record a successfully posted four-byte READ. A rejected post must
    /// leave the request pending for retry.
    pub fn head_read_posted(&mut self) -> Result<()> {
        if !self.needs_head_read() {
            return Err(Error::InvalidArg("unexpected head READ".into()));
        }
        self.reading = true;
        self.refresh = false;
        Ok(())
    }

    /// Apply a completed native-endian head sample. Wake the writer even
    /// for an unchanged head so it can retry at READ-completion cadence.
    pub fn on_head(&mut self, bytes: [u8; 4]) -> Result<()> {
        if !self.reading {
            return Err(Error::InvalidArg("no head READ outstanding".into()));
        }
        let head = u32::from_ne_bytes(bytes) as usize;
        let ring = &mut self.ledger;
        if head >= ring.capacity {
            return Err(Error::ConnectionFault("head outside read ring"));
        }
        let distance = (head + ring.capacity - ring.head) % ring.capacity;
        let mut advanced = 0;
        let mut count = 0;
        for span in &ring.spans {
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
        ring.release(count);
        self.reading = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cumulative_credits_wrap_without_returning_a_live_record() {
        let mut tx = CreditWindow::new(8, 2).unwrap();
        tx.returned = u32::MAX;
        tx.try_write(3, |_| Ok(())).unwrap();
        tx.try_write(5, |_| Ok(())).unwrap();
        tx.on_credit(RecvEvent::Message {
            len: 0,
            imm: Some(0),
        })
        .unwrap();
        assert_eq!(tx.try_write(8, |_| Ok(())).unwrap(), 3);
        assert!(matches!(
            tx.try_write(1, |_| unreachable!()),
            Err(Error::WouldBlock)
        ));
    }
}
