//! Shared ring ownership, progress and retirement. Apply ordered receives
//! before surfacing a send or connection failure.
#![forbid(unsafe_code)]

mod receive;
mod send;
mod setup;
mod shutdown;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use futures::future::BoxFuture;
use futures::task::AtomicWaker;

use self::receive::Incoming;
pub(super) use self::setup::{exchange, prepost, prepost_notifications};
use self::shutdown::Barrier;
use super::StreamRole;
use super::lifecycle::Lifecycle;
use super::ring::{ReceiveRing, RingProtocol};
use crate::v3::registry::{Lane, LaneKey};
use crate::v3::{
    CloseReason, ExportedWords, QueuePair, RecvEvent, RegisteredBuf, RemoteRegion, SharedExport, op,
};
use crate::{Error, Result};

type Receive = op::Recv<RegisteredBuf>;
type Write = op::Write<RegisteredBuf>;

pub(super) struct Receives {
    pub lane: Lane<Receive>,
    pub keys: VecDeque<LaneKey<Receive>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Active,
    DrainingFailure,
    Retired,
    Failed,
}

pub(super) struct State<T> {
    pub tx: Option<T>,
    pub waiting_for_tx: bool,
    pub rx: ReceiveRing,
    pub sealed: bool,
    fin_sent: bool,
    peer_fin: bool,
    eof: bool,
    writes: VecDeque<LaneKey<Write>>,
    status: Status,
}

pub(super) struct Shared<T> {
    pub qp: QueuePair,
    write_lane: Lane<Write>,
    grant: SharedExport,
    control: ExportedWords,
    protocol: RingProtocol,
    pub state: Mutex<State<T>>,
    reader: AtomicWaker,
    pub writer: AtomicWaker,
    pub life: Lifecycle,
}

impl<T: Send> super::AbortTarget for Shared<T> {
    fn abort(&self) {
        self.abort();
    }
}

impl<T> Shared<T> {
    pub fn new(
        qp: QueuePair,
        grant: SharedExport,
        control: ExportedWords,
        protocol: RingProtocol,
        tx: T,
        rx: ReceiveRing,
        depth: usize,
    ) -> Result<Arc<Self>> {
        Ok(Arc::new(Self {
            write_lane: qp.write_lane(depth)?,
            qp,
            grant,
            control,
            protocol,
            state: Mutex::new(State {
                tx: Some(tx),
                waiting_for_tx: false,
                rx,
                sealed: false,
                fin_sent: false,
                peer_fin: false,
                eof: false,
                writes: VecDeque::with_capacity(depth),
                status: Status::Active,
            }),
            reader: AtomicWaker::new(),
            writer: AtomicWaker::new(),
            life: Lifecycle::default(),
        }))
    }

    pub fn abort(&self) {
        let mut state = self.state.lock().unwrap();
        if matches!(state.status, Status::Retired | Status::Failed) {
            return;
        }
        state.status = Status::Failed;
        drop(state);
        self.life.abort();
        self.qp.abort();
        self.reader.wake();
        self.writer.wake();
    }

    pub fn complete(&self, result: Result<()>) -> Result<()> {
        if result.is_err() {
            self.abort();
            return result;
        }
        let mut state = self.state.lock().unwrap();
        if state.status == Status::Failed || !self.life.finish() {
            drop(state);
            self.abort();
            return Err(Error::ConnectionFault("ring aborted during retirement"));
        }
        state.status = Status::Retired;
        drop(state);
        self.writer.wake();
        Ok(())
    }
}

pub(super) struct RingIo {
    incoming: Incoming,
    barrier: Barrier,
    send_error: Option<Error>,
    retirement: BoxFuture<'static, Result<()>>,
    retired: bool,
}

impl RingIo {
    pub fn new(
        qp: &QueuePair,
        receives: Receives,
        role: StreamRole,
        remote_control: RemoteRegion,
        token: RegisteredBuf,
    ) -> Self {
        let observer = qp.clone();
        Self {
            incoming: Incoming::new(receives),
            barrier: Barrier::new(role, remote_control, token),
            send_error: None,
            retired: false,
            retirement: Box::pin(async move {
                match observer.closed().await {
                    CloseReason::PeerDisconnected | CloseReason::LocalClose => {
                        observer.retired().await
                    }
                    _ => Err(Error::ConnectionFault("ring connection failed")),
                }
            }),
        }
    }

    pub fn poll_receives<T>(
        &mut self,
        shared: &Shared<T>,
        cx: &mut Context<'_>,
        apply: impl FnMut(RecvEvent, bool) -> Result<bool>,
    ) -> Poll<Result<()>> {
        shared.life.progress.register(cx.waker());
        if shared.life.aborted() {
            return Poll::Ready(Err(self
                .send_error
                .take()
                .unwrap_or(Error::ConnectionFault("ring aborted"))));
        }
        // Apply the ordered RQ before reporting an outbound or CM failure.
        let received = self.incoming.drain(&mut self.barrier, shared, cx, apply);
        if let Err(error) = received {
            return Poll::Ready(Err(self.send_error.take().unwrap_or(error)));
        }
        if !self.retired
            && let Poll::Ready(result) = self.retirement.as_mut().poll(cx)
        {
            if let Err(error) = result {
                return Poll::Ready(Err(self.send_error.take().unwrap_or(error)));
            }
            self.retired = true;
        }
        if self.send_error.is_some() {
            if !self.incoming.drained() && shared.state.lock().unwrap().status != Status::Failed {
                return Poll::Pending;
            }
            return Poll::Ready(Err(self.send_error.take().unwrap()));
        }
        Poll::Ready(Ok(()))
    }

    // An SQ failure ends writes immediately, but the driver may still dispatch
    // successful data and FIN on the RQ. Keep the original error for progress.
    pub fn fail_send<T>(
        &mut self,
        shared: &Shared<T>,
        cx: &mut Context<'_>,
        error: Error,
    ) -> Poll<Result<()>> {
        if self.incoming.drained() {
            return Poll::Ready(Err(error));
        }
        let mut state = shared.state.lock().unwrap();
        if state.status != Status::Active {
            return Poll::Ready(Err(error));
        }
        state.status = Status::DrainingFailure;
        drop(state);
        self.send_error = Some(error);
        shared.qp.abort();
        shared.writer.wake();
        if !self.retired {
            let qp = shared.qp.clone();
            self.retirement = Box::pin(async move { qp.retired().await });
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}
