use super::{RingWrite, ledger::Ledger, wire::check_credit_window};
use crate::v3::RecvEvent;
use crate::{Error, Result};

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
        let credits = self.window - self.ledger.outstanding();
        let free = self.ledger.free();
        if credits == 0 || free == 0 {
            return Err(Error::WouldBlock);
        }
        let len = requested.min(u16::MAX as usize).min(free);
        let suffix = self.ledger.suffix();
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
        if delta > self.ledger.outstanding() {
            return Err(Error::ConnectionFault("credit exceeds outstanding records"));
        }
        self.ledger.release(delta);
        self.returned = count;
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
