//! Arm-and-park progress for a dedicated CQ pair on one completion channel.

use std::os::fd::AsFd;
use std::sync::Arc;
use std::task::{Context, Poll};

use super::{BATCH, CompletionDriver};
use crate::comp_channel::CompletionChannel;
use crate::cq::CompletionQueue;
use crate::device;
use crate::v3::{FdNotifier, Reactor};
use crate::{Error, Result};

pub(crate) enum FdProgress {
    Work,
    QpFault,
}

pub(crate) struct FdCompletion<N> {
    notifier: N,
    pub(crate) driver: CompletionDriver,
    channel: Arc<CompletionChannel>,
    waiting: bool,
}

impl<N: FdNotifier> FdCompletion<N> {
    pub(crate) fn new(
        ctx: Arc<device::Context>,
        send_depth: i32,
        recv_depth: i32,
        reactor: &impl Reactor<Notifier = N>,
    ) -> Result<Self> {
        let channel = Arc::new(CompletionChannel::new(&ctx)?);
        let notifier = reactor.register(channel.as_fd())?;
        let send = CompletionQueue::with_shared_channel(ctx.clone(), send_depth, channel.clone())?;
        let recv = CompletionQueue::with_shared_channel(ctx, recv_depth, channel.clone())?;
        Ok(Self {
            notifier,
            driver: CompletionDriver::new(send, recv)?,
            channel,
            waiting: false,
        })
    }

    /// A QP state change can produce software flushes during CQ polling
    /// without first generating a hardware notification.
    pub(crate) fn recheck(&mut self) {
        self.waiting = false;
    }

    /// A ready result accounts for one bounded batch. Poll again after
    /// processing it; only Pending permits the outer driver to park.
    pub(crate) fn poll_progress(&mut self, cx: &mut Context<'_>) -> Poll<Result<FdProgress>> {
        if let Err(error) = self.poll_events(cx) {
            self.driver.stop();
            return Poll::Ready(Err(error));
        }
        if self.waiting {
            return Poll::Pending;
        }
        let mut progress = FdProgress::Work;
        let count = self.driver.sweep_or_arm(|_, _| {
            // The only identifiable QP on this pair has stopped admission.
            // Its queues are still usable for terminal completions.
            progress = FdProgress::QpFault;
            Ok(())
        })?;
        match count {
            0 => {
                // poll_events installed the waker before arming and rechecking.
                self.waiting = true;
                Poll::Pending
            }
            _ => Poll::Ready(Ok(progress)),
        }
    }

    fn poll_events(&mut self, cx: &mut Context<'_>) -> Result<()> {
        for _ in 0..BATCH {
            let event = self.notifier.poll_read(cx, || {
                let cq = self.channel.get_cq_event()?;
                // SAFETY: the channel is private to this pair, and both CQs
                // are alive. Ack each retrieved event before leaving the read.
                unsafe { rdma_io_sys::ibv_ack_cq_events(cq, 1) };
                Ok(cq)
            });
            let Poll::Ready(event) = event else {
                return Ok(());
            };
            self.on_event(event?)?;
        }
        // We exhausted the event budget without polling to Pending.
        cx.waker().wake_by_ref();
        Ok(())
    }

    fn on_event(&mut self, cq: *mut rdma_io_sys::ibv_cq) -> Result<()> {
        if cq == self.driver.send.cq.as_raw() {
            self.driver.send.armed = false;
        } else if cq == self.driver.recv.cq.as_raw() {
            self.driver.recv.armed = false;
        } else {
            return Err(Error::ConnectionFault("unexpected CQ on private channel"));
        }
        self.waiting = false;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io;
    use std::os::fd::BorrowedFd;
    use std::task::Waker;

    pub(crate) struct TestReactor;

    impl Reactor for TestReactor {
        type Notifier = TestNotifier;

        fn sleep(&self, _: std::time::Duration) -> impl Future<Output = ()> + Send + 'static {
            std::future::ready(())
        }

        fn register(&self, _: BorrowedFd<'_>) -> io::Result<TestNotifier> {
            Ok(TestNotifier {
                waker: None,
                failed: false,
            })
        }
    }

    pub(crate) struct TestNotifier {
        waker: Option<Waker>,
        failed: bool,
    }

    impl FdNotifier for TestNotifier {
        fn poll_read<T>(
            &mut self,
            cx: &mut Context<'_>,
            _: impl FnMut() -> Result<T>,
        ) -> Poll<Result<T>> {
            if self.failed {
                return Poll::Ready(Err(Error::ConnectionFault("test notifier failed")));
            }
            self.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }

    #[test_log::test]
    fn notification_only_releases_the_emitting_cq() {
        let ctx = require_rdma_device!();
        let mut fd = FdCompletion::new(ctx, 16, 16, &TestReactor).unwrap();
        let mut cx = Context::from_waker(Waker::noop());
        assert!(fd.poll_progress(&mut cx).is_pending());
        fd.recheck();
        assert!(fd.driver.send.armed && fd.driver.recv.armed);
        assert!(fd.poll_progress(&mut cx).is_pending());

        assert!(fd.on_event(std::ptr::null_mut()).is_err());
        assert!(fd.waiting && fd.driver.send.armed && fd.driver.recv.armed);
        fd.on_event(fd.driver.recv.cq.as_raw()).unwrap();
        assert!(!fd.waiting && fd.driver.send.armed && !fd.driver.recv.armed);
        fd.on_event(fd.driver.send.cq.as_raw()).unwrap();
        assert!(!fd.driver.send.armed && !fd.driver.recv.armed);
    }

    #[test_log::test]
    fn empty_pair_parks_and_cq_keeps_channel_alive() {
        let ctx = require_rdma_device!();
        let mut fd = FdCompletion::new(ctx, 16, 16, &TestReactor).unwrap();
        let mut cx = Context::from_waker(Waker::noop());
        assert!(fd.poll_progress(&mut cx).is_pending());
        assert!(fd.notifier.waker.take().is_some());
        assert!(fd.poll_progress(&mut cx).is_pending());
        assert!(fd.notifier.waker.take().is_some());
        fd.notifier.failed = true;
        assert!(matches!(
            fd.poll_progress(&mut cx),
            Poll::Ready(Err(Error::ConnectionFault("test notifier failed")))
        ));
        assert!(fd.driver.stopped);

        let channel = Arc::downgrade(&fd.channel);
        let send = fd.driver.cqs().0.clone();
        drop(fd);
        assert!(channel.upgrade().is_some());
        drop(send);
        assert!(channel.upgrade().is_none());
    }
}
