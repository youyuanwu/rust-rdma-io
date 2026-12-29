use super::{RingWrite, ledger::Ledger, wire::check_capacity};
use crate::{Error, Result};

/// Local completions do not prove that the peer reposted its receives.
struct NotificationWindow {
    capacity: u32,
    sent: u32,
    reposted: u32,
}

impl NotificationWindow {
    fn debt(&self) -> u32 {
        self.sent.wrapping_sub(self.reposted)
    }

    fn available(&self) -> u32 {
        self.capacity - self.debt()
    }

    fn low(&self) -> bool {
        self.available() <= self.capacity / 4
    }

    fn posted(&mut self) {
        self.sent = self.sent.wrapping_add(1);
    }

    fn validate(&self, reposted: u32) -> Result<()> {
        if reposted.wrapping_sub(self.reposted) > self.debt() {
            return Err(Error::ConnectionFault("invalid read-ring repost count"));
        }
        Ok(())
    }
}

#[derive(PartialEq, Eq)]
enum Refresh {
    Idle,
    Requested,
    InFlight,
}

impl Refresh {
    fn request(&mut self) {
        if *self == Self::Idle {
            *self = Self::Requested;
        }
    }
}

/// Read-ring sender. The byte head and notification reposts advance independently.
pub struct ReadWindow {
    ledger: Ledger,
    pipeline: usize,
    byte_limit: usize,
    notifications: NotificationWindow,
    refresh: Refresh,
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
        check_capacity(capacity)?;
        if pipeline < 3 || peer_window < 3 || threshold >= capacity - 1 {
            return Err(Error::InvalidArg("invalid read-ring limits".into()));
        }
        let byte_limit = capacity - 1 - threshold;
        Ok(Self {
            ledger: Ledger::new(capacity, pipeline.min(byte_limit)),
            pipeline,
            byte_limit,
            notifications: NotificationWindow {
                capacity: peer_window.into(),
                sent: 0,
                reposted: 0,
            },
            refresh: Refresh::Idle,
        })
    }

    /// `writes_in_flight` counts locally outstanding data and padding WRs.
    /// `post` must return `WouldBlock` only for an unposted WR. An accepted
    /// padding WR remains charged even if the payload cannot be posted. Check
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
        let len = requested.min(u16::MAX as usize).min(self.byte_limit);
        let suffix = self.ledger.suffix();
        let padding = if len > suffix { suffix } else { 0 };
        // A larger wrapped prefix could never fit, even after a full drain.
        let len = len.min(self.byte_limit - padding);
        let required = 1 + u32::from(padding != 0);
        let reads = usize::from(self.refresh == Refresh::InFlight);
        if writes_in_flight.saturating_add(reads) > self.pipeline - 3
            || required > self.notifications.available()
            || padding + len > self.byte_limit - self.ledger.used()
        {
            self.refresh.request();
            return Err(Error::WouldBlock);
        }
        self.ledger.post(len, padding, |wr| {
            post(wr)?;
            self.notifications.posted();
            Ok(())
        })?;
        if self.notifications.low() || self.byte_limit - self.ledger.used() < 2 * len {
            self.refresh.request();
        }
        Ok(len)
    }

    /// A blocked writer needs a heartbeat even when byte space remains.
    pub fn needs_head_read(&self) -> bool {
        self.refresh == Refresh::Requested
    }

    /// Record a successfully posted eight-byte READ. A rejected post must
    /// leave the request pending for retry.
    pub fn head_read_posted(&mut self) -> Result<()> {
        if !self.needs_head_read() {
            return Err(Error::InvalidArg("unexpected head READ".into()));
        }
        self.refresh = Refresh::InFlight;
        Ok(())
    }

    /// Validate both words before applying either. Wake the writer even
    /// for an unchanged sample so it can retry at READ-completion cadence.
    pub fn on_feedback(&mut self, head: u32, reposted: u32) -> Result<()> {
        if self.refresh != Refresh::InFlight {
            return Err(Error::InvalidArg("no head READ outstanding".into()));
        }
        self.notifications.validate(reposted)?;
        let count = self.ledger.records_to_head(head)?;

        self.ledger.release(count);
        self.notifications.reposted = reposted;
        self.refresh = Refresh::Idle;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repost_rollover_and_invalid_samples_preserve_both_budgets() {
        let mut tx = ReadWindow::new(32, 8, 0, 3).unwrap();
        tx.notifications.sent = u32::MAX - 1;
        tx.notifications.reposted = tx.notifications.sent;
        for _ in 0..3 {
            tx.try_write(2, 0, |_| Ok(())).unwrap();
        }
        tx.head_read_posted().unwrap();
        assert!(tx.on_feedback(6, 2).is_err());
        assert!(tx.on_feedback(6, u32::MAX - 2).is_err());
        assert!(tx.on_feedback(1, 1).is_err());
        assert_eq!((tx.notifications.available(), tx.ledger.used()), (0, 6));
        tx.on_feedback(0, 1).unwrap();
        assert_eq!((tx.notifications.available(), tx.ledger.used()), (3, 6));
    }
}
