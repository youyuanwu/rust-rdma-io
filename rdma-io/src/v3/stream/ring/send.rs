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

/// Read-ring sender. The byte head and notification reposts advance independently.
pub struct ReadWindow {
    ledger: Ledger,
    pipeline: usize,
    peer_window: u32,
    sent: u32,
    seen_reposted: u32,
    threshold: usize,
    refresh: bool,
    reading: bool,
}

impl ReadWindow {
    /// Reserve a one-byte gap plus `threshold` bytes. The pipeline must
    /// accommodate a padding WR, a data WR and a proactive READ. The peer
    /// advertises its notification window independently of this pipeline.
    pub fn new(
        capacity: usize,
        pipeline: usize,
        threshold: usize,
        peer_window: u16,
    ) -> Result<Self> {
        check_capacity(capacity, 1)?;
        if pipeline < 3 || peer_window < 3 || threshold >= capacity - 1 {
            return Err(Error::InvalidArg("invalid read-ring limits".into()));
        }
        Ok(Self {
            ledger: Ledger::new(capacity, pipeline.min(capacity - 1 - threshold)),
            pipeline,
            peer_window: peer_window.into(),
            sent: 0,
            seen_reposted: 0,
            threshold,
            refresh: false,
            reading: false,
        })
    }

    fn available(&self) -> u32 {
        self.peer_window - self.sent.wrapping_sub(self.seen_reposted)
    }

    /// `writes_in_flight` counts locally outstanding data and padding WRs.
    /// Use the same posting contract as [`CreditWindow::try_write`]. Check
    /// [`Self::needs_head_read`] after success as well as backpressure.
    pub fn try_write(
        &mut self,
        requested: usize,
        writes_in_flight: usize,
        mut post: impl FnMut(RingWrite) -> Result<()>,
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
        // Local completions do not prove that the peer reposted its receives.
        let notifications = 1 + u32::from(padding != 0);
        if writes_in_flight.saturating_add(usize::from(self.reading)) > self.pipeline - 3
            || notifications > self.available()
            || padding + len > limit - self.ledger.used
        {
            self.refresh = !self.reading;
            return Err(Error::WouldBlock);
        }
        self.ledger.post(len, padding, |wr| {
            post(wr)?;
            self.sent = self.sent.wrapping_add(1);
            Ok(())
        })?;
        if !self.reading
            && (self.available() <= self.peer_window / 4 || limit - self.ledger.used < 2 * len)
        {
            self.refresh = true;
        }
        Ok(len)
    }

    /// A blocked writer needs a heartbeat even when byte space remains.
    pub fn needs_head_read(&self) -> bool {
        self.refresh && !self.reading
    }

    /// Record a successfully posted eight-byte READ. A rejected post must
    /// leave the request pending for retry.
    pub fn head_read_posted(&mut self) -> Result<()> {
        if !self.needs_head_read() {
            return Err(Error::InvalidArg("unexpected head READ".into()));
        }
        self.reading = true;
        self.refresh = false;
        Ok(())
    }

    /// Validate both words before applying either. Wake the writer even
    /// for an unchanged sample so it can retry at READ-completion cadence.
    pub fn on_feedback(&mut self, head: u32, reposted: u32) -> Result<()> {
        if !self.reading {
            return Err(Error::InvalidArg("no head READ outstanding".into()));
        }
        if reposted.wrapping_sub(self.seen_reposted) > self.sent.wrapping_sub(self.seen_reposted) {
            return Err(Error::ConnectionFault("invalid read-ring repost count"));
        }
        let head = head as usize;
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
        self.seen_reposted = reposted;
        self.reading = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repost_rollover_and_invalid_samples_preserve_both_budgets() {
        let mut tx = ReadWindow::new(32, 8, 0, 3).unwrap();
        tx.sent = u32::MAX - 1;
        tx.seen_reposted = tx.sent;
        for _ in 0..3 {
            tx.try_write(2, 0, |_| Ok(())).unwrap();
        }
        tx.head_read_posted().unwrap();
        assert!(tx.on_feedback(6, 2).is_err());
        assert!(tx.on_feedback(6, u32::MAX - 2).is_err());
        assert!(tx.on_feedback(1, 1).is_err());
        assert_eq!((tx.available(), tx.ledger.used), (0, 6));
        tx.on_feedback(0, 1).unwrap();
        assert_eq!((tx.available(), tx.ledger.used), (3, 6));
    }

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
