//! Application reads, feedback publication and the ordered notification FIFO.

use std::io;
use std::task::{Context, Poll};

use super::{Receives, Shared, Status, shutdown::Barrier};
use crate::v3::stream::ring::{FIN, ReadFeedback, ReceiveRing};
use crate::v3::stream::{flushed, post_error};
use crate::v3::{CloseReason, PostError, RdmaBuf, RecvEvent, RegisteredBuf, op};
use crate::{Error, Result};

impl<T> Shared<T> {
    // Serialize publication with consumption and reposting so a delayed
    // publisher cannot overwrite a newer head with an older sample.
    pub(super) fn publish_head(&self, rx: &ReceiveRing) {
        self.control
            .store(ReadFeedback::HEAD_WORD, u32::from_ne_bytes(rx.head_bytes()))
            .expect("word registrations are nonempty");
    }

    fn on_write(&self, event: RecvEvent, reposted: bool) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        let before = state.rx.head_bytes();
        let id = state.rx.on_write(event)?;
        if reposted {
            state.rx.reposted(id)?;
            self.control
                .store(ReadFeedback::REPOST_WORD, state.rx.reposts())?;
        }
        if state.rx.head_bytes() != before {
            self.publish_head(&state.rx);
        }
        drop(state);
        self.reader.wake();
        Ok(())
    }

    pub fn poll_bytes<'a>(
        &self,
        cx: &mut Context<'_>,
        capacity: usize,
        destination: impl FnOnce(usize) -> &'a mut [u8],
    ) -> Poll<io::Result<usize>> {
        if capacity == 0 {
            return Poll::Ready(Ok(0));
        }
        self.reader.register(cx.waker());
        let mut state = self.state.lock().unwrap();
        if state.eof {
            return Poll::Ready(Ok(0));
        }
        let before = state.rx.head_bytes();
        match state.rx.read_prefix(capacity, |offset, n| {
            self.grant.read_into(offset, destination(n))
        }) {
            Ok(n) => {
                if state.rx.head_bytes() != before {
                    self.publish_head(&state.rx);
                }
                Poll::Ready(Ok(n))
            }
            Err(Error::WouldBlock) if state.peer_fin => {
                state.eof = true;
                Poll::Ready(Ok(0))
            }
            Err(Error::WouldBlock) if state.status == Status::Failed => {
                let kind = if self.qp.close_reason() == Some(CloseReason::PeerDisconnected) {
                    io::ErrorKind::UnexpectedEof
                } else {
                    io::ErrorKind::ConnectionAborted
                };
                Poll::Ready(Err(kind.into()))
            }
            Err(Error::WouldBlock) => Poll::Pending,
            Err(error) => {
                drop(state);
                self.abort();
                Poll::Ready(Err(io::Error::other(error)))
            }
        }
    }
}

pub(super) struct Incoming {
    receives: Receives,
    repost: Option<(RecvEvent, RegisteredBuf)>,
}

impl Incoming {
    pub(super) fn new(receives: Receives) -> Self {
        Self {
            receives,
            repost: None,
        }
    }

    pub(super) fn has_pending(&self) -> bool {
        self.repost.is_some()
    }

    pub(super) fn drained(&self) -> bool {
        self.receives.keys.is_empty() && !self.has_pending()
    }

    // Repost ordinary notifications before applying them. Each marker has
    // its own extra receive budget and is never reposted.
    pub(super) fn drain<T>(
        &mut self,
        barrier: &mut Barrier,
        shared: &Shared<T>,
        cx: &mut Context<'_>,
    ) -> Result<()> {
        let qp = &shared.qp;
        let budget = self.receives.keys.len() + usize::from(self.repost.is_some());
        for _ in 0..budget {
            let (event, slot) = if let Some(pending) = self.repost.take() {
                pending
            } else {
                let Poll::Ready((result, slot)) =
                    self.receives.lane.poll_front(&mut self.receives.keys, cx)
                else {
                    return Ok(());
                };
                if flushed(&result) {
                    continue;
                }
                (result?, slot)
            };
            if barrier.peer_fin {
                return Err(Error::ConnectionFault("message after final ring marker"));
            }
            if let RecvEvent::Message { imm, .. } = event {
                if imm.is_some() || slot.as_slice() != [FIN] {
                    return Err(Error::ConnectionFault("invalid ring marker"));
                }
                barrier.peer_fin = true;
                shared.state.lock().unwrap().peer_fin = true;
                shared.reader.wake();
                continue;
            }
            let reposted = if qp.is_closing() {
                false
            } else {
                match qp.try_submit_lane(&self.receives.lane, op::Recv::new(slot)) {
                    Ok(key) => {
                        self.receives.keys.push_back(key);
                        true
                    }
                    Err(PostError::Rejected(Error::WouldBlock, op)) => {
                        self.repost = Some((event, op.into_inner()));
                        cx.waker().wake_by_ref();
                        return Ok(());
                    }
                    Err(PostError::Rejected(Error::ConnectionFault(_), _)) if qp.is_closing() => {
                        false
                    }
                    Err(error) => return Err(post_error(error)),
                }
            };
            shared.on_write(event, reposted)?;
        }
        if !self.receives.keys.is_empty() {
            cx.waker().wake_by_ref();
        }
        Ok(())
    }
}
