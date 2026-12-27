use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};

use futures::future::BoxFuture;

use super::{AbortTarget, CONTROL_SLOTS, CloseReason, Control, Shared, ring_io};
use crate::v3::stream::rrsocket::{Credit, Message, wire::SGE_BYTES};
use crate::v3::stream::{flushed, post_error};
use crate::v3::{
    PoolConfig, PostError, RdmaBufMut, RecvEvent, RegisteredBuf, RegisteredBufPool, RemoteRegion,
    Submitted, op,
};
use crate::{Error, Result};

struct PendingControl {
    close: Option<Control>,
    ticket: Submitted<op::Write<RegisteredBuf>>,
}

/// Drives ordered receives, credit feedback, local completion and shutdown.
/// Poll independently of application I/O. Dropping this future aborts the QP.
#[must_use = "drive the rrsocket connection alongside application I/O"]
pub struct RrsocketDriver {
    shared: Arc<Shared>,
    receives: ring_io::Receives,
    repost: Option<(RecvEvent, RegisteredBuf)>,
    deferred: Option<Credit>,
    peer_table: RemoteRegion,
    slots: RegisteredBufPool,
    controls: VecDeque<PendingControl>,
    drain_on_release: bool,
    credit_flush: Option<Error>,
    send_error: Option<Error>,
    retirement: BoxFuture<'static, Result<()>>,
    retired: bool,
    done: bool,
}

impl RrsocketDriver {
    pub(super) fn new(
        shared: Arc<Shared>,
        receives: ring_io::Receives,
        peer_table: RemoteRegion,
    ) -> Result<Self> {
        let slots = RegisteredBufPool::new(
            shared.qp.pd(),
            PoolConfig {
                buffer_size: SGE_BYTES,
                buffer_count: CONTROL_SLOTS.into(),
            },
        )?;
        let observer = shared.qp.clone();
        Ok(Self {
            shared,
            receives,
            peer_table,
            slots,
            controls: VecDeque::with_capacity(CONTROL_SLOTS.into()),
            drain_on_release: false,
            repost: None,
            deferred: None,
            credit_flush: None,
            send_error: None,
            retirement: Box::pin(async move { observer.retired().await }),
            retired: false,
            done: false,
        })
    }

    /// Choose how to close the connection when the application drops the stream.
    ///
    /// By default, drop requests full close like librdmacm's `rclose()`. If the
    /// peer is still writing, this can send `DISCONNECT` after `SHUTDOWN`.
    /// Unlike `rclose()`, which ignores the result of `rshutdown(SHUT_RDWR)`,
    /// this driver reports failures of required close controls.
    ///
    /// Enable this for callers such as gRPC that may drop the reader immediately
    /// after write shutdown. Instead of sending a second control on drop, the
    /// driver finishes write shutdown, discards inbound bytes and returns credits
    /// until peer EOF. This changes close sequencing, not error handling.
    /// Explicit write shutdown alone never discards readable bytes.
    ///
    /// When enabled, bound the driver with a deadline and abort if the peer
    /// never closes.
    pub fn drain_on_release(mut self, enabled: bool) -> Self {
        self.drain_on_release = enabled;
        self
    }

    /// Observe application release independently of directional write shutdown.
    pub fn released(&self) -> impl Future<Output = std::time::Instant> + Send + 'static + use<> {
        self.shared.life.released()
    }

    fn apply_credit(&mut self, credit: Credit) -> Result<bool> {
        let shared = &self.shared;
        let mut state = shared.state.lock().unwrap();
        if state.shutdown.terminal() {
            return Ok(true);
        }
        let Some(tx) = &mut state.tx else {
            state.waiting_for_tx = true;
            self.deferred = Some(credit);
            return Ok(false);
        };
        tx.window.on_credit(credit, |offset, bytes| {
            shared.table.read_into(offset, bytes)
        })?;
        drop(state);
        shared.writer.wake();
        Ok(true)
    }

    fn drain_receives(&mut self, cx: &mut Context<'_>) -> Result<()> {
        if let Some(credit) = self.deferred.take()
            && !self.apply_credit(credit)?
        {
            return Ok(());
        }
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
            let shared = &self.shared;
            let qp = &shared.qp;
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
            match Message::decode(event)? {
                Message::Data(len) => {
                    let mut state = shared.state.lock().unwrap();
                    if state.shutdown.peer.is_some() {
                        return Err(Error::ConnectionFault("rrsocket DATA after peer close"));
                    }
                    let id = state.rx.on_data(len)?;
                    if reposted {
                        state.rx.reposted(id)?;
                    }
                    drop(state);
                    shared.reader.wake();
                }
                Message::Sgl(credit) => {
                    if !self.apply_credit(credit)? {
                        return Ok(());
                    }
                }
                Message::Control(control) => {
                    shared.state.lock().unwrap().shutdown.received(control)?;
                    shared.reader.wake();
                    shared.writer.wake();
                }
            }
        }
        if !self.receives.keys.is_empty() {
            cx.waker().wake_by_ref();
        }
        Ok(())
    }

    fn collect_data(&self, cx: &mut Context<'_>) -> Result<bool> {
        let shared = &self.shared;
        let mut state = shared.state.lock().unwrap();
        let Some(tx) = &mut state.tx else {
            state.waiting_for_tx = true;
            return Ok(false);
        };
        let before = tx.keys.len();
        while !tx.keys.is_empty() {
            let Poll::Ready((result, buffers)) = shared.writes.poll_front(&mut tx.keys, cx) else {
                break;
            };
            result?;
            let op::WriteBuffers(head, tail) = buffers;
            tx.send.complete(head)?;
            if let Some(tail) = tail {
                tx.send.complete(tail)?;
            }
            tx.window.completed()?;
        }
        let remaining = tx.keys.len();
        drop(state);
        if remaining < before {
            shared.writer.wake();
        }
        Ok(remaining == 0)
    }

    fn collect_controls(&mut self, cx: &mut Context<'_>) -> Result<()> {
        while let Some(front) = self.controls.front_mut() {
            let Poll::Ready((result, _)) = Pin::new(&mut front.ticket).poll(cx) else {
                break;
            };
            let close = self.controls.pop_front().unwrap().close;
            if let Some(control) = close {
                self.shared
                    .state
                    .lock()
                    .unwrap()
                    .shutdown
                    .completed(control, result)?;
                self.shared.writer.wake();
            } else if flushed(&result) {
                // The matching peer close may still be behind a CQ batch.
                self.credit_flush = result.err();
            } else {
                result?;
            }
        }
        Ok(())
    }

    fn post_controls(&mut self, cx: &mut Context<'_>, drained: bool) -> Result<()> {
        let shared = &self.shared;
        if self.drain_on_release && shared.life.is_released() {
            let mut state = shared.state.lock().unwrap();
            state.shutdown.sealed = true;
            if state.shutdown.peer.is_none() {
                // Consume one bounded prefix without copying from DMA memory.
                match state.rx.read_prefix(usize::MAX, |_, _| Ok(())) {
                    Ok(_) => {
                        drop(state);
                        cx.waker().wake_by_ref();
                    }
                    Err(Error::WouldBlock) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        while self.controls.len() < usize::from(CONTROL_SLOTS) && !shared.qp.is_closing() {
            let (close, update) = {
                let state = shared.state.lock().unwrap();
                if state.shutdown.terminal() {
                    break;
                }
                let disconnect = !self.drain_on_release && shared.life.is_released();
                // Application I/O may have posted another batch since collection.
                let close = if drained
                    && state.tx.as_ref().is_some_and(|tx| tx.keys.is_empty())
                    && !self.controls.iter().any(|c| c.close.is_some())
                {
                    state.shutdown.next(disconnect)
                } else {
                    None
                };
                let update = if close.is_none() && !disconnect && state.shutdown.peer.is_none() {
                    state.rx.next_update()
                } else {
                    None
                };
                (close, update)
            };
            let (offset, imm, bytes) = match (close, update) {
                (Some(control), _) => (0, control.immediate(), None),
                (_, Some((write, _))) => (write.offset, write.immediate, write.descriptor),
                _ => break,
            };
            let mut slot = self.slots.try_acquire()?;
            if let Some(bytes) = bytes {
                slot.as_mut_slice().copy_from_slice(&bytes);
                slot.set_len(bytes.len())?;
            }
            let op = op::Write::with_imm(slot, self.peer_table, offset, imm);
            let ticket = match shared.qp.try_submit(op) {
                Ok(ticket) => ticket,
                Err(PostError::Rejected(Error::ConnectionFault(_), _))
                    if shared.qp.is_closing() =>
                {
                    break;
                }
                Err(error) => return Err(post_error(error)),
            };
            self.controls.push_back(PendingControl { close, ticket });
            if let Some((write, consumed)) = update {
                shared
                    .state
                    .lock()
                    .unwrap()
                    .rx
                    .commit_update(write, consumed);
            }
            // Arm the new ticket even if the CQ completed before submission returned.
            cx.waker().wake_by_ref();
        }
        Ok(())
    }

    fn progress_sends(&mut self, cx: &mut Context<'_>) -> Result<bool> {
        let drained = self.collect_data(cx)?;
        self.collect_controls(cx)?;
        match self.post_controls(cx, drained) {
            Err(Error::WouldBlock) => cx.waker().wake_by_ref(),
            other => other?,
        }
        Ok(drained && self.controls.is_empty())
    }

    fn fail_send(&mut self, error: Error) {
        self.send_error = Some(error);
        self.shared.state.lock().unwrap().failed = true;
        self.shared.qp.abort();
        self.shared.writer.wake();
    }

    fn turn(&mut self, cx: &mut Context<'_>) -> Poll<Result<()>> {
        self.shared.life.progress.register(cx.waker());
        if self.shared.life.aborted() {
            let error = self.shared.state.lock().unwrap().post_failure.take();
            return Poll::Ready(Err(
                error.unwrap_or(Error::ConnectionFault("rrsocket aborted"))
            ));
        }
        if let Err(error) = self.drain_receives(cx) {
            return Poll::Ready(Err(self.send_error.take().unwrap_or(error)));
        }
        let sends_done = if self.send_error.is_some() {
            false
        } else {
            match self.progress_sends(cx) {
                Ok(done) => done,
                Err(error) => {
                    self.fail_send(error);
                    false
                }
            }
        };
        let terminal = self.shared.state.lock().unwrap().shutdown.terminal();
        if terminal && sends_done && !self.shared.qp.is_closing() {
            self.shared.qp.request_close();
        }
        if !self.retired
            && let Poll::Ready(result) = self.retirement.as_mut().poll(cx)
        {
            if let Err(error) = result {
                return Poll::Ready(Err(self.send_error.take().unwrap_or(error)));
            }
            self.retired = true;
        }
        // An SQ failure or CM event can arrive before the final DATA and
        // control notifications. Collect all ordered receives before EOF.
        if !self.receives.keys.is_empty() || self.repost.is_some() || self.deferred.is_some() {
            return Poll::Pending;
        }
        // An uncertain control post may never complete. The core retains its
        // DMA resources; only a successful stream outcome requires retirement.
        if let Some(error) = self.send_error.take() {
            return Poll::Ready(Err(error));
        }
        if !self.retired {
            return Poll::Pending;
        }
        let reason = self.shared.qp.close_reason();
        self.shared
            .state
            .lock()
            .unwrap()
            .shutdown
            .check_disconnect(reason, self.shared.qp.cm_failed())?;
        if !terminal {
            return Poll::Ready(Err(self.credit_flush.take().unwrap_or(
                Error::ConnectionFault("rrsocket disconnected without protocol close"),
            )));
        }
        if !sends_done {
            return Poll::Pending;
        }
        match reason {
            Some(CloseReason::LocalClose | CloseReason::PeerDisconnected) => Poll::Ready(Ok(())),
            _ => Poll::Ready(Err(Error::ConnectionFault("rrsocket retirement failed"))),
        }
    }
}

impl Future for RrsocketDriver {
    type Output = Result<()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut result = ready!(self.turn(cx));
        self.done = true;
        let shared = &self.shared;
        if result.is_ok() && !shared.life.finish() {
            result = Err(Error::ConnectionFault("rrsocket aborted during retirement"));
        }
        if result.is_err() {
            shared.abort();
        }
        shared.state.lock().unwrap().retired = self.retired;
        shared.reader.wake();
        shared.writer.wake();
        Poll::Ready(result)
    }
}

impl Drop for RrsocketDriver {
    fn drop(&mut self) {
        if !self.done {
            self.shared.abort();
        }
    }
}

#[cfg(all(test, feature = "tokio"))]
#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn uncertain_control_failure_drains_receives_without_waiting_for_retirement() {
    use super::{RrsocketConfig, RrsocketStream};
    use crate::v3::driver::tests::{CM_REMOVAL, cm_fixture, listen_ephemeral};
    use crate::v3::op::private::Direction;
    use crate::v3::{RdmaDriver, TokioReactor};
    use crate::wc::WorkCompletion;
    use futures::{AsyncReadExt, AsyncWriteExt, FutureExt};
    use std::time::Duration;

    let device = require_rdma_device!(rxe);
    let _guard = CM_REMOVAL.lock().await;
    let (ctx, addr) = cm_fixture(&device);
    tokio::time::timeout(Duration::from_secs(5), async {
        let (handle, core) = RdmaDriver::builder()
            .reactor(TokioReactor)
            .build(ctx)
            .unwrap();
        let core = tokio::spawn(core.run());
        let listener = listen_ephemeral(&handle, addr.ip()).await;
        let config = RrsocketConfig::default();
        let prepared = handle
            .prepare_connect_with_sge(listener.local_addr(), config.queue_depths().unwrap(), 2)
            .await
            .unwrap();
        let submitter = prepared.0.submitter.upgrade().unwrap();
        let ((mut stream, mut driver), (mut peer, peer_driver)) = tokio::try_join!(
            RrsocketStream::establish(prepared, config),
            RrsocketStream::accept(&listener, config),
        )
        .unwrap();
        let peer_driver = tokio::spawn(peer_driver);
        peer.write_all(b"last").await.unwrap();
        peer.flush().await.unwrap();

        // No hardware WR backs this registration. Withhold its CQE until
        // the driver reports the post error after draining the RQ.
        let slot = driver.slots.try_acquire().unwrap();
        let op = op::Write::with_imm(slot, driver.peer_table, 0, Control::Shutdown.immediate());
        let posting = submitter
            .registry
            .try_register(op)
            .map_err(|(e, _)| e)
            .unwrap();
        let mut wc = WorkCompletion::default();
        wc.inner.qp_num = submitter.registry.qp_num();
        wc.inner.wr_id = posting.wr_id();
        posting.uncertain().unwrap();
        driver.fail_send(Error::ConnectionFault("uncertain control"));
        let result = tokio::time::timeout(Duration::from_secs(2), &mut driver).await;
        let pending = stream.shared.qp.retired().now_or_never().is_none();
        let only_uncertain = submitter.registry.only_uncertain();
        submitter.dispatch(Direction::Send, wc).unwrap();
        drop(submitter);
        handle.shutdown();
        core.await.unwrap().unwrap();
        assert!(pending && only_uncertain);
        assert!(matches!(
            result,
            Ok(Err(Error::ConnectionFault("uncertain control")))
        ));
        let mut bytes = Vec::new();
        assert!(stream.read_to_end(&mut bytes).await.is_err());
        assert_eq!(bytes, b"last");
        assert!(peer_driver.await.unwrap().is_err());
    })
    .await
    .expect("rrsocket failure drain timed out");
}
