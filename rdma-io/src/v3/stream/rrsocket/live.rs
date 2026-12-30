use std::collections::VecDeque;
use std::io::{self, IoSlice};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use futures::task::AtomicWaker;
use futures_io::{AsyncRead, AsyncWrite};

use super::super::{
    AbortTarget, DEFAULT_RING_CAPACITY, StreamAbort, flushed, lifecycle::Lifecycle, ring_io,
};
use super::{
    Control, DataWrite, ReceiveWindow, SendWindow, TABLE_BYTES, decode_handshake, encode_handshake,
};
use crate::v3::buf::RegisteredBufRing;
use crate::v3::registry::{Lane, LaneKey};
use crate::v3::{
    CloseReason, DriverHandle, Listener, PostError, PreparedQueuePair, QueueDepths, QueuePair,
    RdmaBufMut, RegisteredBuf, SharedExport, SharedRegisteredMemory, op,
};
use crate::{Error, Result};

mod driver;
pub use driver::RrsocketDriver;

const CONTROL_SLOTS: u16 = 4;
type Data = op::Write<op::WriteBuffers>;

/// Local queue reservations and registered storage, independent of the peer.
#[derive(Clone, Copy, Debug)]
pub struct RrsocketConfig {
    /// Bytes of registered local storage for outgoing DATA writes.
    pub send_capacity: usize,
    /// Bytes of local receive storage, split into two equal halves.
    pub receive_capacity: usize,
    /// Total SQ entries, including four reserved for feedback and close.
    pub send_depth: u16,
    /// Advertised DATA credits. The physical RQ also reserves four
    /// notifications for SGL and CTRL, which do not consume DATA credits.
    pub recv_window: u16,
}

impl Default for RrsocketConfig {
    fn default() -> Self {
        Self {
            send_capacity: DEFAULT_RING_CAPACITY,
            receive_capacity: DEFAULT_RING_CAPACITY,
            send_depth: 384,
            recv_window: 384,
        }
    }
}

impl RrsocketConfig {
    /// Validate the buffer and window settings and include the reserved control slots.
    pub fn queue_depths(self) -> Result<QueueDepths> {
        if self.send_depth <= CONTROL_SLOTS
            || self.recv_window == 0
            || self.send_capacity < super::send::LOW_WATER
            || self.receive_capacity < 2
            || !self.receive_capacity.is_multiple_of(2)
            || self.send_capacity > u32::MAX as usize
            || self.receive_capacity > u32::MAX as usize
        {
            return Err(Error::InvalidArg(
                "invalid rrsocket queue or buffer size".into(),
            ));
        }
        Ok(QueueDepths {
            send: self.send_depth.into(),
            recv: u32::from(self.recv_window) + u32::from(CONTROL_SLOTS),
        })
    }
}

#[derive(Default)]
struct Shutdown {
    sealed: bool,
    local: Option<Control>,
    peer: Option<Control>,
    disconnect_flush: Option<Error>,
}

impl Shutdown {
    fn terminal(&self) -> bool {
        self.local == Some(Control::Disconnect)
            || self.peer == Some(Control::Disconnect)
            || (self.local == Some(Control::Shutdown) && self.peer == Some(Control::Shutdown))
    }

    fn next(&self, disconnect: bool) -> Option<Control> {
        if self.terminal() || self.disconnect_flush.is_some() {
            None
        } else if disconnect || (self.sealed && self.peer.is_some()) {
            Some(Control::Disconnect)
        } else if self.sealed && self.local.is_none() {
            Some(Control::Shutdown)
        } else {
            None
        }
    }

    fn completed(&mut self, control: Control, result: Result<()>) -> Result<()> {
        if control == Control::Disconnect
            && self.local == Some(Control::Shutdown)
            && flushed(&result)
        {
            // The peer DISCONNECT may still be queued behind other receives.
            self.disconnect_flush = result.err();
        } else {
            result?;
            self.local = Some(control);
        }
        Ok(())
    }

    fn check_disconnect(&mut self, reason: Option<CloseReason>, cm_failed: bool) -> Result<()> {
        if let Some(error) = self.disconnect_flush.take() {
            if self.peer != Some(Control::Disconnect)
                || reason != Some(CloseReason::PeerDisconnected)
                || cm_failed
            {
                return Err(error);
            }
            tracing::debug!(%error, "peer closed before redundant rrsocket DISCONNECT completed");
        }
        if cm_failed {
            return Err(Error::ConnectionFault("rrsocket CM teardown failed"));
        }
        Ok(())
    }

    fn received(&mut self, control: Control) -> Result<()> {
        match control {
            Control::Keepalive => return Ok(()),
            Control::Shutdown if self.peer.is_none() => {}
            Control::Disconnect if self.peer != Some(Control::Disconnect) => self.sealed = true,
            _ => return Err(Error::ConnectionFault("duplicate rrsocket close")),
        }
        self.peer = Some(control);
        Ok(())
    }
}

struct Tx {
    window: SendWindow,
    send: RegisteredBufRing,
    keys: VecDeque<LaneKey<Data>>,
}

struct State {
    // Taken only while an application write is synchronously posting.
    tx: Option<Tx>,
    waiting_for_tx: bool,
    rx: ReceiveWindow,
    shutdown: Shutdown,
    post_failure: Option<Error>,
    failed: bool,
    retired: bool,
}

struct Shared {
    qp: QueuePair,
    table: SharedExport,
    receive: SharedExport,
    writes: Lane<Data>,
    state: Mutex<State>,
    life: Lifecycle,
    reader: AtomicWaker,
    writer: AtomicWaker,
}

impl AbortTarget for Shared {
    fn abort(&self) {
        if self.life.abort() {
            self.qp.abort();
            self.reader.wake();
            self.writer.wake();
        }
    }
}

/// Experimental native rsocket v1 byte stream for IP-addressed RC with
/// WRITE_WITH_IMM. Apply caller deadlines to setup and driver retirement.
/// Closing writes keeps the read direction open. Drop requests full close
/// unless [`RrsocketDriver::drain_on_release`] is enabled.
pub struct RrsocketStream {
    shared: Arc<Shared>,
}

impl RrsocketStream {
    /// Open an rsocket connection and return its stream and independently driven protocol task.
    pub async fn connect(
        driver: &DriverHandle,
        addr: SocketAddr,
        config: RrsocketConfig,
    ) -> Result<(Self, RrsocketDriver)> {
        let prepared = driver
            .prepare_connect_with_sge(addr, config.queue_depths()?, 2)
            .await?;
        Self::establish(prepared, config).await
    }

    /// Accept one rsocket connection and return its stream and protocol task.
    pub async fn accept(
        listener: &Listener,
        config: RrsocketConfig,
    ) -> Result<(Self, RrsocketDriver)> {
        let prepared = listener
            .prepare_accept_with_sge(config.queue_depths()?, 2)
            .await?;
        Self::establish(prepared, config).await
    }

    async fn establish(
        prepared: PreparedQueuePair,
        config: RrsocketConfig,
    ) -> Result<(Self, RrsocketDriver)> {
        let depths = config.queue_depths()?;
        let caps = prepared.capabilities()?;
        if !caps.immediate_data
            || caps.send_capacity < depths.send as usize
            || caps.recv_capacity < depths.recv as usize
        {
            return Err(Error::InvalidArg(
                "insufficient rrsocket QP capabilities".into(),
            ));
        }
        // Reject malformed requests before accepting the child. The active
        // response is only available after the managed QP is established.
        let request = prepared
            .request()
            .map(|h| decode_handshake(&h.private_data))
            .transpose()?;
        let pd = prepared.pd();
        let table = prepared.publish_shared(SharedRegisteredMemory::register(pd, TABLE_BYTES)?)?;
        let receive = prepared.publish_shared(SharedRegisteredMemory::register(
            pd,
            config.receive_capacity,
        )?)?;
        let send = RegisteredBufRing::new(pd, config.send_capacity)?;
        let depth = config.send_depth - CONTROL_SLOTS;
        let receives = ring_io::prepost_notifications(&prepared, depths.recv as usize)?;
        let local = encode_handshake(table.descriptor(), receive.descriptor(), config.recv_window)?;
        let (qp, response, writes) = prepared
            .establish_with_write_lane(local, depth.into())
            .await?;
        let peer = match request {
            Some(peer) => peer,
            None => decode_handshake(&response.private_data)?,
        };
        let tx = Tx {
            window: SendWindow::new(peer, config.send_capacity, depth)?,
            send,
            keys: VecDeque::with_capacity(depth.into()),
        };
        let rx = ReceiveWindow::new(receive.descriptor(), config.recv_window, peer)?;
        let shared = Arc::new(Shared {
            writes,
            qp,
            table,
            receive,
            state: Mutex::new(State {
                tx: Some(tx),
                waiting_for_tx: false,
                rx,
                shutdown: Shutdown::default(),
                post_failure: None,
                failed: false,
                retired: false,
            }),
            life: Lifecycle::default(),
            reader: AtomicWaker::new(),
            writer: AtomicWaker::new(),
        });
        let driver = RrsocketDriver::new(shared.clone(), receives, peer.table)?;
        Ok((Self { shared }, driver))
    }

    /// Return the peer address recorded by RDMA CM, if available.
    pub fn peer_addr(&self) -> Option<SocketAddr> {
        self.shared.qp.peer_addr()
    }

    /// Request immediate connection teardown instead of a graceful half-close.
    pub fn abort(&self) {
        self.shared.abort();
    }

    /// Obtain a weak cancellation handle that does not keep the connection alive.
    pub fn abort_handle(&self) -> StreamAbort {
        StreamAbort::new(&self.shared)
    }

    fn post_data(
        &self,
        send: &mut RegisteredBufRing,
        input: &mut Input<'_, '_>,
        wr: DataWrite,
    ) -> Result<LaneKey<Data>> {
        let imm = wr.immediate();
        let [first, second] = wr.local;
        let mut head = send.acquire(first)?;
        let mut tail = if second.is_empty() {
            None
        } else {
            Some(send.acquire(second)?)
        };
        input.fill(&mut head)?;
        if let Some(buf) = &mut tail {
            input.fill(buf)?;
        }
        let op = op::Write::with_imm(op::WriteBuffers(head, tail), wr.remote, wr.offset, imm);
        match self.shared.qp.try_submit_lane(&self.shared.writes, op) {
            Ok(key) => Ok(key),
            Err(PostError::Rejected(error, op)) => {
                let op::WriteBuffers(head, tail) = op.into_inner();
                if let Some(tail) = tail {
                    send.rollback(tail)?;
                }
                send.rollback(head)?;
                // Admission may close before the driver observes the final RQ batch.
                if matches!(error, Error::ConnectionFault(_)) && self.shared.qp.is_closing() {
                    return Err(Error::WouldBlock);
                }
                Err(error)
            }
            Err(PostError::Fault(error)) => Err(error),
        }
    }

    fn poll_send(&self, cx: &mut Context<'_>, bufs: &[IoSlice<'_>]) -> Poll<io::Result<usize>> {
        let requested = bufs.iter().fold(0usize, |n, b| n.saturating_add(b.len()));
        if requested == 0 {
            return Poll::Ready(Ok(0));
        }
        let shared = &self.shared;
        shared.writer.register(cx.waker());
        let mut tx = {
            let mut state = shared.state.lock().unwrap();
            if state.shutdown.sealed
                || state.failed
                || shared.life.aborted()
                || shared.qp.is_closing()
            {
                return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
            }
            state.tx.take().expect("exclusive stream writer")
        };
        let mut input = Input { bufs, offset: 0 };
        let mut attempted = false;
        let result = tx.window.try_write(requested, |wr| {
            attempted = true;
            tx.keys
                .push_back(self.post_data(&mut tx.send, &mut input, wr)?);
            Ok(())
        });
        let mut state = shared.state.lock().unwrap();
        state.tx = Some(tx);
        if let Err(super::WriteError {
            accepted: accepted @ 1..,
            error,
        }) = result
        {
            // AsyncWrite must return the accepted prefix. Preserve the actual
            // posting fault for the driver rather than reporting a generic abort.
            state.post_failure = Some(error);
            state.failed = true;
            drop(state);
            shared.abort();
            return Poll::Ready(Ok(accepted));
        }
        let resume = std::mem::take(&mut state.waiting_for_tx);
        drop(state);
        if attempted || resume {
            shared.life.progress.wake();
        }
        match result {
            Ok(n) => Poll::Ready(Ok(n)),
            Err(super::WriteError {
                error: Error::WouldBlock,
                ..
            }) => {
                if shared.qp.is_closing() {
                    return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
                }
                // A transient registry or lease lock has no completion to wake us.
                if attempted {
                    cx.waker().wake_by_ref();
                }
                Poll::Pending
            }
            Err(fault) => {
                shared.abort();
                Poll::Ready(Err(io::Error::other(fault.error)))
            }
        }
    }

    fn poll_bytes<'a>(
        &self,
        cx: &mut Context<'_>,
        capacity: usize,
        dst: impl FnOnce(usize) -> &'a mut [u8],
    ) -> Poll<io::Result<usize>> {
        let shared = &self.shared;
        shared.reader.register(cx.waker());
        let mut state = shared.state.lock().unwrap();
        match state.rx.read_prefix(capacity, |offset, n| {
            shared.receive.read_into(offset, dst(n))
        }) {
            Ok(n) => {
                drop(state);
                if n != 0 {
                    shared.life.progress.wake();
                }
                Poll::Ready(Ok(n))
            }
            Err(Error::WouldBlock) if state.shutdown.peer.is_some() => Poll::Ready(Ok(0)),
            Err(Error::WouldBlock) if shared.life.aborted() => {
                let kind = if shared.qp.close_reason() == Some(CloseReason::PeerDisconnected) {
                    io::ErrorKind::UnexpectedEof
                } else {
                    io::ErrorKind::ConnectionAborted
                };
                Poll::Ready(Err(kind.into()))
            }
            Err(Error::WouldBlock) => Poll::Pending,
            Err(error) => {
                drop(state);
                shared.abort();
                Poll::Ready(Err(io::Error::other(error)))
            }
        }
    }
}

// One advancing cursor per application call, including across a local wrap.
struct Input<'a, 'b> {
    bufs: &'a [IoSlice<'b>],
    offset: usize,
}

impl Input<'_, '_> {
    fn copy(&mut self, mut dst: &mut [u8]) -> Result<()> {
        while !dst.is_empty() {
            let (buf, rest) = self
                .bufs
                .split_first()
                .ok_or(Error::ConnectionFault("short rrsocket input"))?;
            let n = dst.len().min(buf.len() - self.offset);
            dst[..n].copy_from_slice(&buf[self.offset..self.offset + n]);
            dst = &mut dst[n..];
            self.offset += n;
            if self.offset == buf.len() {
                self.bufs = rest;
                self.offset = 0;
            }
        }
        Ok(())
    }

    fn fill(&mut self, slot: &mut RegisteredBuf) -> Result<()> {
        self.copy(slot.as_mut_slice())?;
        slot.set_len(slot.capacity())
    }
}

impl Drop for RrsocketStream {
    fn drop(&mut self) {
        self.shared.life.release();
    }
}

impl AsyncRead for RrsocketStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        self.poll_bytes(cx, buf.len(), |n| &mut buf[..n])
    }
}

impl AsyncWrite for RrsocketStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.poll_send(cx, &[IoSlice::new(buf)])
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.poll_send(cx, bufs)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let shared = &self.shared;
        shared.writer.register(cx.waker());
        let state = shared.state.lock().unwrap();
        if state.failed || shared.life.aborted() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if state.tx.as_ref().is_some_and(|tx| tx.keys.is_empty()) {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let shared = &self.shared;
        shared.writer.register(cx.waker());
        let mut state = shared.state.lock().unwrap();
        if state.failed || shared.life.aborted() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if state.shutdown.local.is_some() || state.retired {
            return Poll::Ready(Ok(()));
        }
        if !state.shutdown.sealed {
            state.shutdown.sealed = true;
            drop(state);
            shared.life.progress.wake();
        }
        Poll::Pending
    }
}

#[cfg(feature = "tokio")]
impl tokio::io::AsyncRead for RrsocketStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let n = std::task::ready!(
            self.poll_bytes(cx, buf.remaining(), |n| buf.initialize_unfilled_to(n))
        )?;
        buf.advance(n);
        Poll::Ready(Ok(()))
    }
}

#[cfg(feature = "tokio")]
impl tokio::io::AsyncWrite for RrsocketStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write(self, cx, buf)
    }
    fn is_write_vectored(&self) -> bool {
        true
    }
    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write_vectored(self, cx, bufs)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_flush(self, cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_close(self, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "tokio")]
    #[test_log::test(tokio::test(flavor = "current_thread"))]
    async fn delayed_establishment_delivers_data_after_peer_retirement() {
        use crate::v3::driver::tests::{CM_REMOVAL, cm_fixture, listen_ephemeral};
        use crate::v3::{RdmaDriver, TokioReactor};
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
            let addr = listener.local_addr();
            let config = RrsocketConfig::default();
            let depths = config.queue_depths().unwrap();
            for passive in [true, false] {
                let mut peer = std::pin::pin!(async {
                    if passive {
                        RrsocketStream::connect(&handle, addr, config).await
                    } else {
                        RrsocketStream::accept(&listener, config).await
                    }
                });
                let prepared = if passive {
                    tokio::select! {
                        result = listener.prepare_accept_with_sge(depths, 2) => result.unwrap(),
                        _ = &mut peer => panic!("peer completed before accept"),
                    }
                } else {
                    handle
                        .prepare_connect_with_sge(addr, depths, 2)
                        .await
                        .unwrap()
                };
                let life = prepared.0.life.clone();
                // Submit the handshake, then leave the reply unpolled until
                // the peer has sent DATA, disconnected and retired our QP.
                let mut setup = std::pin::pin!(RrsocketStream::establish(prepared, config));
                assert!(setup.as_mut().now_or_never().is_none());
                let (mut sender, progress) = peer.await.unwrap();
                sender.write_all(b"hello").await.unwrap();
                drop(sender);
                progress.await.unwrap();
                life.exports.retired().await.unwrap();
                let (mut stream, progress) = setup.await.unwrap();
                progress.await.unwrap();
                let mut bytes = Vec::new();
                stream.read_to_end(&mut bytes).await.unwrap();
                assert_eq!(bytes, b"hello");
                assert!(stream.write(b"x").await.is_err());
            }
            handle.shutdown();
            core.await.unwrap().unwrap();
        })
        .await
        .expect("delayed rrsocket establishment timed out");
    }

    #[test]
    fn receive_headroom_is_not_advertised_as_data_credits() {
        use crate::v3::{RemoteAccess, RemoteRegion};
        let config = RrsocketConfig {
            recv_window: 1,
            ..Default::default()
        };
        let depths = config.queue_depths().unwrap();
        let table = RemoteRegion::new(0x1000, 1, 32, RemoteAccess::Write).unwrap();
        let receive = RemoteRegion::new(0x20000, 2, 4096, RemoteAccess::Write).unwrap();
        let header = encode_handshake(table, receive, config.recv_window).unwrap();
        let peer = decode_handshake(&header.private_data).unwrap();
        assert_eq!(
            depths.recv - u32::from(peer.credits),
            u32::from(CONTROL_SLOTS)
        );
        let mut rx = ReceiveWindow::new(receive, config.recv_window, peer).unwrap();
        rx.on_data(1).unwrap();
        assert!(rx.on_data(1).is_err());
    }

    #[test]
    fn vectored_input_advances_across_fragments_and_a_local_wrap() {
        let bufs = [
            IoSlice::new(b""),
            IoSlice::new(b"abcd"),
            IoSlice::new(b""),
            IoSlice::new(b"efghi"),
            IoSlice::new(b"j"),
        ];
        let mut input = Input {
            bufs: &bufs,
            offset: 0,
        };
        let mut ring = [0; 10];
        input.copy(&mut ring[7..]).unwrap();
        input.copy(&mut ring[..2]).unwrap();
        input.copy(&mut ring[2..7]).unwrap();
        assert_eq!(&ring, b"defghijabc");
        assert!(input.copy(&mut [0]).is_err());
    }

    #[test]
    fn half_close_keeps_the_reverse_direction_open_until_the_final_control() {
        let mut peer_first = Shutdown::default();
        peer_first.received(Control::Shutdown).unwrap();
        assert!(!peer_first.sealed);
        assert_eq!(peer_first.next(false), None);
        peer_first.sealed = true;
        assert_eq!(peer_first.next(false), Some(Control::Disconnect));
        peer_first.local = Some(Control::Disconnect);
        assert!(peer_first.terminal());

        let mut local_first = Shutdown {
            sealed: true,
            ..Default::default()
        };
        assert_eq!(local_first.next(false), Some(Control::Shutdown));
        local_first.local = Some(Control::Shutdown);
        assert!(!local_first.terminal());
        assert_eq!(local_first.next(false), None);
        assert_eq!(local_first.next(true), Some(Control::Disconnect));
        local_first.received(Control::Shutdown).unwrap();
        assert!(local_first.terminal());
        assert_eq!(local_first.next(true), None);
    }

    #[test]
    fn drop_after_half_close_requires_both_peer_disconnect_events() {
        let flush = || Error::WorkCompletion {
            status: rdma_io_sys::IBV_WC_WR_FLUSH_ERR,
            vendor_err: 77,
        };
        let half_closed = || Shutdown {
            sealed: true,
            local: Some(Control::Shutdown),
            ..Default::default()
        };
        for peer_first in [false, true] {
            let mut close = half_closed();
            assert_eq!(close.next(true), Some(Control::Disconnect));
            if peer_first {
                close.received(Control::Disconnect).unwrap();
            }
            close.completed(Control::Disconnect, Err(flush())).unwrap();
            assert_eq!(close.next(true), None);
            if !peer_first {
                assert!(!close.terminal());
                close.received(Control::Disconnect).unwrap();
            }
            close
                .check_disconnect(Some(CloseReason::PeerDisconnected), false)
                .unwrap();
            assert_eq!(close.local, Some(Control::Shutdown));
        }
        for (peer, reason, cm_failed) in [
            (None, CloseReason::PeerDisconnected, false),
            (
                Some(Control::Shutdown),
                CloseReason::PeerDisconnected,
                false,
            ),
            (Some(Control::Disconnect), CloseReason::LocalClose, false),
            (Some(Control::Disconnect), CloseReason::QpFailure, false),
            (
                Some(Control::Disconnect),
                CloseReason::PeerDisconnected,
                true,
            ),
        ] {
            let mut close = half_closed();
            close.completed(Control::Disconnect, Err(flush())).unwrap();
            if let Some(peer) = peer {
                close.received(peer).unwrap();
            }
            assert!(matches!(
                close.check_disconnect(Some(reason), cm_failed),
                Err(Error::WorkCompletion { vendor_err: 77, .. })
            ));
        }
    }

    #[test]
    fn required_close_and_general_errors_are_never_deferred() {
        for control in [Control::Shutdown, Control::Disconnect] {
            let failure = Error::WorkCompletion {
                status: rdma_io_sys::IBV_WC_WR_FLUSH_ERR,
                vendor_err: 77,
            };
            assert!(
                Shutdown::default()
                    .completed(control, Err(failure))
                    .is_err()
            );
        }
        for peer_first in [false, true] {
            let mut close = Shutdown::default();
            close.completed(Control::Shutdown, Ok(())).unwrap();
            assert_eq!(close.next(true), Some(Control::Disconnect));
            if peer_first {
                close.received(Control::Disconnect).unwrap();
            }
            let failure = Error::WorkCompletion {
                status: rdma_io_sys::IBV_WC_GENERAL_ERR,
                vendor_err: 0x3ff,
            };
            assert!(matches!(
                close.completed(Control::Disconnect, Err(failure)),
                Err(Error::WorkCompletion {
                    status: rdma_io_sys::IBV_WC_GENERAL_ERR,
                    vendor_err: 0x3ff
                })
            ));
        }
    }

    #[test]
    fn successful_close_write_does_not_hide_a_late_cm_failure() {
        let mut close = Shutdown::default();
        close.completed(Control::Disconnect, Ok(())).unwrap();
        close.received(Control::Disconnect).unwrap();
        assert!(
            close
                .check_disconnect(Some(CloseReason::PeerDisconnected), true)
                .is_err()
        );
    }

    #[test]
    fn disconnect_seals_writes_without_requiring_a_reply() {
        let mut close = Shutdown::default();
        close.received(Control::Keepalive).unwrap();
        assert_eq!(close.next(true), Some(Control::Disconnect));
        close.received(Control::Disconnect).unwrap();
        assert!(close.sealed && close.terminal());
        assert_eq!(close.next(false), None);
        assert!(close.received(Control::Shutdown).is_err());
    }
}
