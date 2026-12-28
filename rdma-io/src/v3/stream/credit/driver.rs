use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};

use super::{CreditWindow, RingIo, Shared};
use crate::v3::stream::post_error;
use crate::v3::{PostError, RecvEvent, Submitted, op};
use crate::{Error, Result};

#[cfg(all(test, feature = "tokio"))]
mod tests;

/// Drives credit-ring I/O and shutdown through local retirement. Poll from
/// establishment, even while the application is idle. Dropping this future
/// before completion aborts the connection.
#[must_use = "drive the credit-ring connection alongside application I/O"]
pub struct CreditRingDriver {
    shared: Arc<Shared<CreditWindow>>,
    io: RingIo,
    credit: Option<Submitted<op::Send<()>>>,
    advertised: u32,
    done: bool,
}

impl CreditRingDriver {
    pub(super) fn new(shared: Arc<Shared<CreditWindow>>, io: RingIo) -> Self {
        Self {
            shared,
            io,
            credit: None,
            advertised: 0,
            done: false,
        }
    }

    /// Observe when the application drops the stream, not when it closes
    /// writes. The detached wait retains neither the driver nor the QP.
    pub fn released(&self) -> impl Future<Output = std::time::Instant> + Send + 'static + use<> {
        self.shared.life.released()
    }

    fn turn(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let shared = &self.shared;
        ready!(self.io.poll_receives(shared, cx, |event, reposted| {
            match event {
                RecvEvent::RemoteWrite { .. } => shared.on_write(event, reposted)?,
                RecvEvent::Message { .. } => {
                    let mut state = shared.state.lock().unwrap();
                    let Some(tx) = &mut state.tx else {
                        state.waiting_for_tx = true;
                        return Ok(false);
                    };
                    tx.on_credit(event)?;
                    drop(state);
                    shared.writer.wake();
                }
            }
            Ok(true)
        }))?;
        match self.poll_sends(cx) {
            Poll::Ready(Err(error)) => self.io.fail_send(&self.shared, cx, error),
            result => result,
        }
    }

    fn return_credits(&mut self, cx: &mut Context<'_>) -> Result<()> {
        let qp = &self.shared.qp;
        if let Some(ticket) = &mut self.credit {
            let Poll::Ready((result, ())) = Pin::new(ticket).poll(cx) else {
                return Ok(());
            };
            self.credit = None;
            result?;
        }
        if self.io.peer_fin() {
            return Ok(());
        }
        let count = self.shared.state.lock().unwrap().rx.credits();
        if count != self.advertised && !qp.is_closing() {
            match qp.try_submit(op::Send::with_imm((), count)) {
                Ok(ticket) => {
                    self.credit = Some(ticket);
                    self.advertised = count;
                }
                Err(PostError::Rejected(Error::WouldBlock, _)) => {}
                Err(PostError::Rejected(Error::ConnectionFault(_), _)) if qp.is_closing() => {
                    return Ok(());
                }
                Err(error) => return Err(post_error(error)),
            }
            // Arm the new ticket or retry transient registry contention.
            cx.waker().wake_by_ref();
        }
        Ok(())
    }

    fn poll_sends(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let writes_drained = self.shared.collect_writes(cx)?;
        self.return_credits(cx)?;
        self.io
            .poll_shutdown(&self.shared, cx, writes_drained, self.credit.is_none())
    }
}

impl Future for CreditRingDriver {
    type Output = Result<()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let result = ready!(self.turn(cx));
        self.done = true;
        Poll::Ready(self.shared.complete(result))
    }
}

impl Drop for CreditRingDriver {
    fn drop(&mut self) {
        if !self.done {
            self.shared.abort();
        }
    }
}
