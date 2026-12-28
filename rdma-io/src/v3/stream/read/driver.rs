use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};

use super::{ReadFeedback, ReadWindow, RingIo, Shared};
use crate::v3::stream::post_error;
use crate::v3::{PostError, QueuePair, RdmaBuf, RegisteredBuf, RemoteRegion, Submitted, op};
use crate::{Error, Result};

#[cfg(all(test, feature = "tokio"))]
mod tests;

pub(super) struct Sender {
    pub(super) window: ReadWindow,
    remote_control: RemoteRegion,
    sample: Option<RegisteredBuf>,
    read: Option<Submitted<op::Read<RegisteredBuf>>>,
}

impl Sender {
    pub(super) fn new(
        window: ReadWindow,
        remote_control: RemoteRegion,
        sample: RegisteredBuf,
    ) -> Self {
        Self {
            window,
            remote_control,
            sample: Some(sample),
            read: None,
        }
    }

    // Post immediately on pressure or low water. Progress retries transient
    // admission contention even if the application cancels the blocked write.
    pub(super) fn refresh(&mut self, qp: &QueuePair) -> Result<()> {
        if !self.window.needs_head_read() || qp.is_closing() {
            return Ok(());
        }
        let sample = self
            .sample
            .take()
            .ok_or(Error::ConnectionFault("missing head READ buffer"))?;
        match qp.try_submit(op::Read::new(sample, self.remote_control, 0)) {
            Ok(ticket) => {
                self.read = Some(ticket);
                self.window.head_read_posted()
            }
            Err(PostError::Rejected(Error::WouldBlock, op)) => {
                self.sample = Some(op.into_inner());
                Ok(())
            }
            Err(PostError::Rejected(Error::ConnectionFault(_), op)) if qp.is_closing() => {
                self.sample = Some(op.into_inner());
                Ok(())
            }
            Err(error) => Err(post_error(error)),
        }
    }
}

/// Drives read-ring I/O and shutdown through local retirement. Poll from
/// establishment, even while the application is idle. Dropping this future
/// before completion aborts the connection.
#[must_use = "drive the read-ring connection alongside application I/O"]
pub struct ReadRingDriver {
    shared: Arc<Shared<Sender>>,
    io: RingIo,
    done: bool,
}

impl ReadRingDriver {
    pub(super) fn new(shared: Arc<Shared<Sender>>, io: RingIo) -> Self {
        Self {
            shared,
            io,
            done: false,
        }
    }

    /// Observe when the application drops the stream, not when it closes
    /// writes. The detached wait retains neither the driver nor the QP.
    pub fn released(&self) -> impl Future<Output = std::time::Instant> + Send + 'static + use<> {
        self.shared.life.released()
    }

    fn poll_head(&self, cx: &mut Context<'_>) -> Result<bool> {
        let shared = &self.shared;
        let mut state = shared.state.lock().unwrap();
        let sealed = state.sealed;
        let Some(tx) = &mut state.tx else {
            state.waiting_for_tx = true;
            return Ok(false);
        };
        if let Some(ticket) = &mut tx.read {
            let Poll::Ready((result, sample)) = Pin::new(ticket).poll(cx) else {
                return Ok(false);
            };
            tx.read = None;
            result?;
            let feedback = ReadFeedback::decode(sample.as_slice())?;
            tx.window.on_feedback(feedback.head, feedback.reposted)?;
            tx.sample = Some(sample);
            drop(state);
            // Unchanged samples also drive heartbeat retries.
            shared.writer.wake();
        } else if !sealed && tx.window.needs_head_read() && !shared.qp.is_closing() {
            let mut tx = state.tx.take().unwrap();
            drop(state);
            let result = tx.refresh(&shared.qp);
            shared.state.lock().unwrap().tx = Some(tx);
            result?;
            cx.waker().wake_by_ref();
            return Ok(false);
        }
        Ok(true)
    }

    fn turn(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let shared = &self.shared;
        ready!(self.io.poll_receives(shared, cx, |event, reposted| {
            shared.on_write(event, reposted)?;
            Ok(true)
        }))?;
        match self.poll_sends(cx) {
            Poll::Ready(Err(error)) => self.io.fail_send(&self.shared, cx, error),
            result => result,
        }
    }

    fn poll_sends(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        let shared = &self.shared;
        let writes_drained = shared.collect_writes(cx)?;
        let head_drained = self.poll_head(cx)?;
        self.io
            .poll_shutdown(shared, cx, writes_drained && head_drained, true)
    }
}

impl Future for ReadRingDriver {
    type Output = Result<()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let result = ready!(self.turn(cx));
        self.done = true;
        Poll::Ready(self.shared.complete(result))
    }
}

impl Drop for ReadRingDriver {
    fn drop(&mut self) {
        if !self.done {
            self.shared.abort();
        }
    }
}
