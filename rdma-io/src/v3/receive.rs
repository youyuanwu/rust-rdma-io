//! Driver-owned receives, using the same registry and tickets as explicit RECV.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use futures::channel::oneshot;
use futures::future::Shared;
use futures::stream::{self, BoxStream};
use futures::{FutureExt, StreamExt};

use super::cm::VerbsQp;
use super::op::{Recv, private::Direction};
use super::post::Submitter;
use super::{
    PoolConfig, PostError, ReceivedBuf, RecvEvent, RegisteredBuf, RegisteredBufPool, Submitted,
};
use crate::pd::ProtectionDomain;
use crate::{Error, Result};

#[derive(Default)]
struct Messages {
    // Each queued message owns a distinct slot, so the private pool bounds this queue.
    ready: VecDeque<Result<ReceivedBuf>>,
    waiting: Option<(oneshot::Sender<()>, Shared<oneshot::Receiver<()>>)>,
    closed: bool,
}

#[derive(Clone, Default)]
pub(super) struct Inbox(Arc<Mutex<Messages>>);

impl Inbox {
    pub(super) async fn next(&self) -> Option<Result<ReceivedBuf>> {
        loop {
            let changed = {
                let mut messages = self.0.lock().unwrap();
                if messages.closed || !messages.ready.is_empty() {
                    return messages.ready.pop_front();
                }
                // An idle stream may retain a pending next(). Notify waiters
                // without handing any of them exclusive access to the queue.
                let (_, changed) = messages.waiting.get_or_insert_with(|| {
                    let (tx, rx) = oneshot::channel();
                    (tx, rx.shared())
                });
                changed.clone()
            };
            changed.await.expect("inbox owns the notification sender");
        }
    }

    fn publish(&self, item: Option<Result<ReceivedBuf>>) {
        let mut messages = self.0.lock().unwrap();
        match item {
            Some(item) => messages.ready.push_back(item),
            None => messages.closed = true,
        }
        let waiting = messages.waiting.take();
        drop(messages);
        if let Some((tx, _)) = waiting {
            let _ = tx.send(());
        }
    }
}

pub(super) struct Managed {
    available: BoxStream<'static, Result<RegisteredBuf>>,
    posted: VecDeque<Submitted<Recv<RegisteredBuf>>>,
    inbox: Inbox,
}

impl Drop for Managed {
    fn drop(&mut self) {
        self.inbox.publish(None);
    }
}

impl Managed {
    pub(super) fn new(pd: &Arc<ProtectionDomain>, config: PoolConfig) -> Result<(Self, Inbox)> {
        if config.buffer_size > u32::MAX as usize {
            return Err(Error::InvalidArg(
                "receive slot exceeds the verbs SGE limit".into(),
            ));
        }
        let pool = RegisteredBufPool::new(pd, config)?;
        // Keep the pending acquisition across driver turns. A returned lease
        // wakes even a parked FD driver without a control message or CQ event.
        let available = stream::unfold(
            pool,
            |pool| async move { Some((pool.acquire().await, pool)) },
        )
        .boxed();
        let inbox = Inbox::default();
        Ok((
            Self {
                available,
                posted: VecDeque::new(),
                inbox: inbox.clone(),
            },
            inbox,
        ))
    }

    pub(super) fn refill(&mut self, cx: &mut Context<'_>, qp: &Submitter<VerbsQp>) -> Result<()> {
        let depth = qp.registry.depth(Direction::Recv);
        while self.posted.len() < depth {
            let Poll::Ready(slot) = self.available.poll_next_unpin(cx) else {
                break;
            };
            let buf = slot.expect("pool stream never terminates")?;
            let ticket = qp.try_post(Recv::new(buf)).map_err(|error| match error {
                PostError::Rejected(error, _) | PostError::Fault(error) => error,
            })?;
            self.posted.push_back(ticket);
        }
        Ok(())
    }

    /// Only the driver can complete these tickets. Collect after its sweep,
    /// retaining post order even if a later ticket becomes ready first.
    pub(super) fn progress(
        &mut self,
        cx: &mut Context<'_>,
        qp: &Submitter<VerbsQp>,
        replenish: bool,
    ) -> Result<()> {
        while let Some(ticket) = self.posted.front_mut() {
            let Some((result, buf)) = ticket.now_or_never() else {
                break;
            };
            self.posted.pop_front();
            if !replenish
                && matches!(
                    result,
                    Err(Error::WorkCompletion {
                        status: rdma_io_sys::IBV_WC_WR_FLUSH_ERR,
                        ..
                    })
                )
            {
                // A flushed slot is not a message or a stream failure on close.
                continue;
            }
            let RecvEvent::Message { imm, .. } = result? else {
                return Err(Error::ConnectionFault(
                    "managed receive consumed a remote write",
                ));
            };
            self.inbox.publish(Some(Ok(ReceivedBuf { buf, imm })));
        }
        if replenish {
            self.refill(cx, qp)?;
        }
        Ok(())
    }

    pub(super) fn fail(&self, error: Error) {
        self.inbox.publish(Some(Err(error)));
    }
}
