//! Per-QP routing for accepted and concurrently posting work requests.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError, Weak};
use std::task::{Context, Waker};

use futures::channel::oneshot;
use futures::future::FusedFuture;

use super::op::private::Direction;
use super::submitted::{Complete, OpCell};
use super::{Operation, Submitted};
use crate::wc::WorkCompletion;
use crate::{Error, Result};

mod lane;
pub(super) use lane::{Lane, LaneKey, LaneOp};
use lane::{LaneState, Stored};

#[derive(Clone)]
pub(super) struct Registry {
    qp_num: u32,
    send: Queue,
    recv: Queue,
}

type Queue = Arc<Mutex<Table>>;
type Admission<'a, Op, T = Submitted<Op>> = std::result::Result<Posting<'a, T>, (Error, Op)>;

#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub(super) depth: u32,
    pub(super) operations: usize,
}

struct Table {
    slots: Vec<Slot>,
    lane: Option<Box<LaneState>>,
    free: Vec<usize>,
    stride: u64,
    operation_limit: usize,
    retained: usize,
    read_limit: u8,
    reads: u8,
    waiters: VecDeque<Waiting>,
    posting_waker: Option<Waker>,
    closed: bool,
}

struct Slot {
    wr_id: u64,
    entry: Option<Entry>,
}

struct Entry {
    target: Target,
    phase: Phase,
    detached: bool,
    read: bool,
}

enum Target {
    Ticket(Arc<dyn Complete>),
    Lane(usize),
}

enum Publish {
    Ticket(Arc<dyn Complete>),
    Lane(Option<Waker>),
    Detached(Stored),
}

impl Publish {
    fn complete(self, wc: WorkCompletion) -> Result<()> {
        match self {
            Self::Ticket(cell) => return cell.complete(wc),
            Self::Lane(Some(waker)) => waker.wake(),
            Self::Lane(None) => {}
            Self::Detached(op) => drop(op),
        }
        Ok(())
    }
}

struct Waiting {
    read: bool,
    sender: oneshot::Sender<()>,
}

enum Phase {
    Posting,
    Posted,
    Uncertain,
    Early(WorkCompletion),
    Disputed,
}

impl Table {
    fn try_admit(queue: &Queue, read: bool) -> Result<MutexGuard<'_, Self>> {
        let state = match queue.try_lock() {
            Ok(state) => state,
            Err(TryLockError::WouldBlock) => return Err(Error::WouldBlock),
            Err(TryLockError::Poisoned(err)) => panic!("registry poisoned: {err}"),
        };
        state.check_capacity(read)?;
        Ok(state)
    }

    fn new(direction: Direction, limits: Limits) -> Self {
        let capacity = limits.depth;
        // Low bit: CQ direction. Next bits: slot. All remaining bits: generation.
        let stride = u64::from(capacity).next_power_of_two() << 1;
        let slots = (0..capacity)
            .map(|i| Slot {
                wr_id: stride | (u64::from(i) << 1) | direction as u64,
                entry: None,
            })
            .collect();
        Self {
            slots,
            lane: None,
            free: (0..capacity as usize).rev().collect(),
            stride,
            operation_limit: limits.operations,
            retained: 0,
            read_limit: 0,
            reads: 0,
            waiters: VecDeque::new(),
            posting_waker: None,
            closed: false,
        }
    }

    fn check_capacity(&self, read: bool) -> Result<()> {
        if self.closed {
            return Err(Error::ConnectionFault("queue admission closed"));
        }
        if self.slots.is_empty() || self.operation_limit == 0 {
            return Err(Error::InvalidArg("queue has no operation capacity".into()));
        }
        if read && self.read_limit == 0 {
            return Err(Error::InvalidArg(
                "QP has no outbound READ/atomic capacity".into(),
            ));
        }
        if self.retained == self.operation_limit {
            return Err(Error::UncollectedResults);
        }
        let active = self.slots.len() - self.free.len();
        if self.free.is_empty()
            || active + self.retained >= self.operation_limit
            || (read && self.reads == self.read_limit)
        {
            return Err(Error::WouldBlock);
        }
        Ok(())
    }

    fn install<'a, Op: Operation>(
        &mut self,
        table: &'a Queue,
        op: Op,
    ) -> Posting<'a, Submitted<Op>> {
        let (cell, ticket) = OpCell::new(op);
        self.route(table, Target::Ticket(cell), ticket, Op::USES_READ_CREDIT)
    }

    fn route<'a, T>(
        &mut self,
        table: &'a Queue,
        target: Target,
        ticket: T,
        read: bool,
    ) -> Posting<'a, T> {
        let index = self.free.pop().expect("capacity checked under table lock");
        self.reads += u8::from(read);
        let slot = &mut self.slots[index];
        slot.entry = Some(Entry {
            target,
            phase: Phase::Posting,
            detached: false,
            read,
        });
        Posting {
            table,
            wr_id: slot.wr_id,
            ticket,
        }
    }

    fn lookup(&mut self, wr_id: u64) -> Result<(usize, &mut Entry)> {
        let index = ((wr_id & (self.stride - 1)) >> 1) as usize;
        let entry = self
            .slots
            .get_mut(index)
            .filter(|slot| slot.wr_id == wr_id)
            .and_then(|slot| slot.entry.as_mut())
            .ok_or(Error::ConnectionFault("unknown or stale work request ID"))?;
        Ok((index, entry))
    }

    fn retire(&mut self, index: usize) -> Entry {
        let slot = &mut self.slots[index];
        let entry = slot.entry.take().expect("retiring an empty registry slot");
        self.reads -= u8::from(entry.read);
        // Posting without a CQE is a rollback, not an uncollected result.
        if !entry.detached && !matches!(entry.phase, Phase::Posting) {
            self.retained += 1;
        }
        if let Some(next) = slot.wr_id.checked_add(self.stride) {
            slot.wr_id = next;
            self.free.push(index);
        } else {
            self.closed = true;
            tracing::error!(
                index,
                "work request generation exhausted; closing admission"
            );
        }
        entry
    }

    fn finish(&mut self, index: usize, wc: WorkCompletion) -> (Publish, bool) {
        let entry = self.retire(index);
        let publish = match entry.target {
            Target::Ticket(cell) => Publish::Ticket(cell),
            Target::Lane(key) => {
                let lane = self.lane.as_mut().unwrap();
                if entry.detached {
                    Publish::Detached(lane.remove(key))
                } else {
                    Publish::Lane(lane.complete(key, wc))
                }
            }
        };
        (publish, !self.waiters.is_empty())
    }
}

// Wake outside the table lock. Only the application future owns the operation;
// a notification is an invitation to retry, not a partial reservation.
fn notify(queue: &Queue) {
    loop {
        let (sender, wake_all) = {
            let mut state = queue.lock().unwrap();
            let capacity = state.check_capacity(false);
            if matches!(capacity, Err(Error::WouldBlock)) {
                return;
            }
            // A blocked READ must not hide an eligible SEND or WRITE.
            let read_ready = capacity.is_err() || state.reads < state.read_limit;
            let Some(pos) = state.waiters.iter().position(|w| !w.read || read_ready) else {
                return;
            };
            let waiting = state.waiters.remove(pos).expect("selected waiter");
            (waiting.sender, capacity.is_err())
        };
        if sender.send(()).is_ok() && !wake_all {
            return;
        }
    }
}

struct Waiter<'a> {
    queue: &'a Queue,
    receiver: oneshot::Receiver<()>,
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        if self.receiver.is_terminated() {
            return;
        }
        let mut state = self.queue.lock().unwrap();
        let pos = state
            .waiters
            .iter()
            .position(|w| w.sender.is_connected_to(&self.receiver));
        let sender = pos.and_then(|i| state.waiters.remove(i));
        drop(state);
        if sender.is_none() {
            // Selected but cancelled before retrying.
            notify(self.queue);
        }
    }
}

/// A ticket does not keep its QP alive. Its generation distinguishes a live
/// route from a completed result even after the slot has been reused.
pub(super) struct Receipt {
    table: Weak<Mutex<Table>>,
    wr_id: u64,
}

impl Drop for Receipt {
    fn drop(&mut self) {
        let Some(table) = self.table.upgrade() else {
            return;
        };
        let mut state = table.lock().unwrap();
        if let Ok((_, entry)) = state.lookup(self.wr_id) {
            entry.detached = true;
            return;
        }
        state.retained = state.retained.checked_sub(1).expect("unaccounted ticket");
        if !state.waiters.is_empty() {
            drop(state);
            notify(&table);
        }
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        // Losing the registry is not evidence that the device stopped accessing memory.
        let mut unresolved = 0;
        for slot in &mut self.slots {
            if let Some(entry) = slot.entry.take() {
                match entry.target {
                    Target::Ticket(cell) => std::mem::forget(cell),
                    Target::Lane(key) => std::mem::forget(self.lane.as_mut().unwrap().remove(key)),
                }
                unresolved += 1;
            }
        }
        if unresolved != 0 {
            tracing::error!(
                unresolved,
                "retaining unresolved operations on registry loss"
            );
        }
    }
}

impl Registry {
    pub(super) fn new(qp_num: u32, send: Limits, recv: Limits) -> Self {
        Self {
            qp_num,
            send: Arc::new(Mutex::new(Table::new(Direction::Send, send))),
            recv: Arc::new(Mutex::new(Table::new(Direction::Recv, recv))),
        }
    }

    fn table(&self, direction: Direction) -> &Queue {
        match direction {
            Direction::Send => &self.send,
            Direction::Recv => &self.recv,
        }
    }

    pub(super) fn qp_num(&self) -> u32 {
        self.qp_num
    }

    pub(super) fn depth(&self, direction: Direction) -> usize {
        self.table(direction).lock().unwrap().slots.len()
    }

    pub(super) fn capacity(&self, direction: Direction) -> usize {
        let table = self.table(direction).lock().unwrap();
        table.slots.len().min(table.operation_limit)
    }

    pub(super) fn send_closed(&self) -> bool {
        self.send.lock().unwrap().closed
    }

    /// Set once after CM establishment, before handing out the public QP.
    pub(super) fn set_read_limit(&self, limit: u8) {
        self.send.lock().unwrap().read_limit = limit;
    }

    pub(super) fn read_capacity(&self) -> usize {
        let table = self.send.lock().unwrap();
        usize::from(table.read_limit)
            .min(table.slots.len())
            .min(table.operation_limit)
    }

    /// After admission stops, a posting token (even with an early CQE) still
    /// holds a route. Completed but uncollected tickets do not.
    pub(super) fn drained(&self) -> bool {
        [&self.send, &self.recv].into_iter().all(|queue| {
            let state = queue.lock().unwrap();
            state.closed && state.slots.iter().all(|slot| slot.entry.is_none())
        })
    }

    pub(super) fn unresolved(&self) -> usize {
        [&self.send, &self.recv]
            .into_iter()
            .map(|queue| {
                let state = queue.lock().unwrap();
                state
                    .slots
                    .iter()
                    .filter(|slot| slot.entry.is_some())
                    .count()
            })
            .sum()
    }

    /// After quiescing and requesting flush, a provider may never complete a
    /// WR whose acceptance it did not confirm. Never count such a WR as drained.
    pub(super) fn only_uncertain(&self) -> bool {
        let mut uncertain = false;
        for queue in [&self.send, &self.recv] {
            let state = queue.lock().unwrap();
            if !state.closed {
                return false;
            }
            for entry in state.slots.iter().filter_map(|slot| slot.entry.as_ref()) {
                if !matches!(entry.phase, Phase::Uncertain) {
                    return false;
                }
                uncertain = true;
            }
        }
        uncertain
    }

    /// Never wait for a queue lock or register a waiter on the immediate path.
    pub(super) fn try_register<Op: Operation>(&self, op: Op) -> Admission<'_, Op> {
        let table = self.table(Op::DIRECTION);
        match Table::try_admit(table, Op::USES_READ_CREDIT) {
            Ok(mut state) => Ok(state.install(table, op)),
            Err(error) => Err((error, op)),
        }
    }

    pub(super) async fn register<Op: Operation>(&self, op: Op) -> Admission<'_, Op> {
        let queue = self.table(Op::DIRECTION);
        let mut retry = false;
        loop {
            let mut waiter = {
                let mut state = queue.lock().unwrap();
                match state.check_capacity(Op::USES_READ_CREDIT) {
                    Ok(()) => return Ok(state.install(queue, op)),
                    Err(Error::WouldBlock) => {
                        let (sender, receiver) = oneshot::channel();
                        state.waiters.push_back(Waiting {
                            read: Op::USES_READ_CREDIT,
                            sender,
                        });
                        // A woken READ or atomic may have lost the shared credit while
                        // general send capacity is still available.
                        if retry && Op::USES_READ_CREDIT && state.check_capacity(false).is_ok() {
                            drop(state);
                            notify(queue);
                        }
                        Waiter { queue, receiver }
                    }
                    Err(error) => return Err((error, op)),
                }
            };
            (&mut waiter.receiver)
                .await
                .expect("queue retains waiting senders");
            retry = true;
        }
    }

    fn close_queue(queue: &Queue) -> bool {
        let mut state = queue.lock().unwrap();
        state.closed = true;
        !state.waiters.is_empty()
    }

    /// Existing posting tokens and accepted requests still need to resolve.
    pub(super) fn stop_admission(&self, direction: Direction) {
        let queue = self.table(direction);
        if Self::close_queue(queue) {
            notify(queue);
        }
    }

    pub(super) fn stop(&self) {
        // A waker may synchronously try to post in the opposite direction.
        let sends = Self::close_queue(&self.send);
        let receives = Self::close_queue(&self.recv);
        if sends {
            notify(&self.send);
        }
        if receives {
            notify(&self.recv);
        }
    }

    /// Stop new posts and wait for calls already inside verbs. A rollback or
    /// an early CQE resolved by the poster will not generate another CQ event.
    pub(super) fn quiesce(
        &self,
        direction: Direction,
        cx: &mut Context<'_>,
        drain: bool,
    ) -> Result<bool> {
        self.stop_admission(direction);
        let mut state = self.table(direction).lock().unwrap();
        let mut posted = false;
        for entry in state.slots.iter().filter_map(|slot| slot.entry.as_ref()) {
            match entry.phase {
                Phase::Disputed => {
                    return Err(Error::ConnectionFault(
                        "completion for a rejected work request",
                    ));
                }
                Phase::Posting | Phase::Early(_) => {
                    state.posting_waker = Some(cx.waker().clone());
                    return Ok(false);
                }
                Phase::Posted => posted = true,
                Phase::Uncertain => {}
            }
        }
        Ok(!drain || !posted)
    }

    /// Direction comes from the CQ, not the opcode (invalid on a failed WC).
    pub(super) fn dispatch(&self, direction: Direction, wc: WorkCompletion) -> Result<()> {
        if wc.qp_num() != self.qp_num {
            return Err(Error::ConnectionFault("completion for a different QP"));
        }
        let (publish, has_waiters) = {
            let mut table = self.table(direction).lock().unwrap();
            let (index, entry) = table.lookup(wc.wr_id())?;
            match entry.phase {
                Phase::Posting => {
                    entry.phase = Phase::Early(wc);
                    return Ok(());
                }
                Phase::Early(_) | Phase::Disputed => {
                    return Err(Error::ConnectionFault("duplicate early completion"));
                }
                Phase::Posted | Phase::Uncertain => table.finish(index, wc),
            }
        };
        let result = publish.complete(wc);
        if has_waiters {
            notify(self.table(direction));
        }
        result
    }
}

/// The ticket cannot escape to the caller until verbs confirms acceptance.
#[must_use = "resolve the posting call before releasing its route"]
pub(super) struct Posting<'a, T> {
    table: &'a Queue,
    wr_id: u64,
    ticket: T,
}

pub(super) trait Token: Sized {
    type Op: Operation;
    fn accept(self, posting: impl FnOnce() -> Receipt) -> Self;
    fn recover(self, input: Option<Stored>) -> Self::Op;
}

impl<Op: Operation> Token for Submitted<Op> {
    type Op = Op;

    fn accept(self, posting: impl FnOnce() -> Receipt) -> Self {
        self.accepted(posting())
    }

    fn recover(self, input: Option<Stored>) -> Op {
        debug_assert!(input.is_none());
        self.into_unposted()
    }
}

impl<T: Token> Posting<'_, T> {
    pub(super) fn wr_id(&self) -> u64 {
        self.wr_id
    }

    pub(super) fn posted(self) -> Result<T> {
        self.resolve(Phase::Posted)
    }

    /// No usable bad_wr. Keep a routable slot, but never expose its ticket.
    pub(super) fn uncertain(self) -> Result<()> {
        self.resolve(Phase::Uncertain).map(drop)
    }

    fn resolve(self, phase: Phase) -> Result<T> {
        let mut table = self.table.lock().unwrap();
        let wake = table.posting_waker.take();
        let (index, entry) = table.lookup(self.wr_id)?;
        if matches!(phase, Phase::Uncertain) && matches!(entry.target, Target::Lane(_)) {
            entry.detached = true;
        }
        match entry.phase {
            Phase::Posting => {
                entry.phase = phase;
                drop(table);
            }
            Phase::Early(wc) => {
                let (publish, has_waiters) = table.finish(index, wc);
                drop(table);
                publish.complete(wc)?;
                if has_waiters {
                    notify(self.table);
                }
            }
            Phase::Posted | Phase::Uncertain | Phase::Disputed => {
                unreachable!("only one posting token per operation")
            }
        }
        if let Some(waker) = wake {
            waker.wake();
        }
        Ok(self.ticket.accept(|| Receipt {
            table: Arc::downgrade(self.table),
            wr_id: self.wr_id,
        }))
    }

    /// Roll back only a confirmed rejection. A contradictory CQE is a driver fault.
    pub(super) fn unposted(self) -> Result<T::Op> {
        let mut table = self.table.lock().unwrap();
        let (index, entry) = table.lookup(self.wr_id)?;
        if !matches!(entry.phase, Phase::Posting) {
            // No poster remains to resolve this entry. Wake shutdown so it
            // reports the contradiction and quarantines instead of waiting.
            entry.phase = Phase::Disputed;
            let wake = table.posting_waker.take();
            drop(table);
            if let Some(waker) = wake {
                waker.wake();
            }
            return Err(Error::ConnectionFault(
                "completion for a rejected work request",
            ));
        }
        let entry = table.retire(index);
        let has_waiters = !table.waiters.is_empty();
        let input = match entry.target {
            Target::Ticket(_) => None,
            Target::Lane(key) => Some(table.lane.as_mut().unwrap().remove(key)),
        };
        let wake = table.posting_waker.take();
        drop(table);
        drop(entry);
        if let Some(waker) = wake {
            waker.wake();
        }
        if has_waiters {
            notify(self.table);
        }
        Ok(self.ticket.recover(input))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v3::op::tests::Probe;
    use futures::FutureExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::{Context, Wake, Waker};

    fn registry(depth: u32, operations: usize) -> Registry {
        let limits = Limits { depth, operations };
        Registry::new(17, limits, limits)
    }

    fn completion(wr_id: u64, bytes: u32) -> WorkCompletion {
        let mut wc = WorkCompletion::default();
        wc.inner.qp_num = 17;
        wc.inner.wr_id = wr_id;
        wc.inner.byte_len = bytes;
        wc
    }

    #[test]
    fn early_completion_cannot_free_a_posting_slot_or_be_overwritten() {
        let registry = registry(1, 2);
        let posting = registry.try_register(Probe(Arc::new(()))).unwrap();
        let id = posting.wr_id();
        std::thread::scope(|s| {
            s.spawn(|| {
                registry
                    .dispatch(Direction::Send, completion(id, 12))
                    .unwrap()
            });
        });
        assert!(
            registry
                .dispatch(Direction::Send, completion(id, 99))
                .is_err()
        );
        let next = Arc::new(());
        let Err((Error::WouldBlock, unposted)) = registry.try_register(Probe(next.clone())) else {
            panic!("slot reused before posting resolved");
        };
        assert!(Arc::ptr_eq(&unposted.0, &next));

        let ticket = posting.posted().unwrap();
        let second = registry.try_register(unposted).unwrap();
        assert_ne!(second.wr_id(), id);
        assert!(
            registry
                .dispatch(Direction::Send, completion(id, 99))
                .is_err()
        );
        assert_eq!(ticket.now_or_never().unwrap().0.unwrap(), 12);
        assert!(Arc::ptr_eq(&second.unposted().unwrap().0, &next));
    }

    #[test]
    fn rejects_misrouted_completions_and_dispatches_out_of_order() {
        let registry = registry(2, 2);
        let a = registry.try_register(Probe(Arc::new(()))).unwrap();
        let b = registry.try_register(Probe(Arc::new(()))).unwrap();
        let wc_a = completion(a.wr_id(), 8);
        let wc_b = completion(b.wr_id(), 16);
        let mut a = a.posted().unwrap();
        let b = b.posted().unwrap();

        let mut wrong_qp = wc_a;
        wrong_qp.inner.qp_num += 1;
        assert!(registry.dispatch(Direction::Send, wrong_qp).is_err());
        assert!(registry.dispatch(Direction::Recv, wc_a).is_err());
        assert!(
            registry
                .dispatch(Direction::Send, completion(u64::MAX, 0))
                .is_err()
        );
        registry.dispatch(Direction::Send, wc_b).unwrap();
        assert_eq!(b.now_or_never().unwrap().0.unwrap(), 16);
        assert!((&mut a).now_or_never().is_none());
        registry.dispatch(Direction::Send, wc_a).unwrap();
        assert_eq!(a.now_or_never().unwrap().0.unwrap(), 8);
    }

    #[test]
    fn rollback_invalidates_id_and_detached_work_stays_registered() {
        let registry = registry(1, 1);
        let input = Arc::new(());
        let weak = Arc::downgrade(&input);
        let first = registry.try_register(Probe(input)).unwrap();
        let stale = completion(first.wr_id(), 0);
        let op = first.unposted().unwrap();
        let retry = registry.try_register(op).unwrap();
        let wc = completion(retry.wr_id(), 32);
        drop(retry.posted().unwrap());
        assert!(registry.dispatch(Direction::Send, stale).is_err());
        assert!(weak.upgrade().is_some());
        assert!(matches!(
            registry.try_register(Probe(Arc::new(()))),
            Err((Error::WouldBlock, _))
        ));
        registry.dispatch(Direction::Send, wc).unwrap();
        assert!(weak.upgrade().is_none());
        assert!(registry.dispatch(Direction::Send, wc).is_err());
    }

    #[derive(Default)]
    struct Signal(AtomicBool);

    impl Wake for Signal {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::Release);
        }
    }

    #[test]
    fn lane_collects_in_post_order_across_early_completion_and_route_reuse() {
        let registry = registry(2, 3);
        let lane = registry.lane::<Probe>(2).unwrap();
        let post = || {
            registry
                .try_register_lane(&lane, Probe(Arc::new(())))
                .unwrap()
        };
        let first = post();
        let wc = completion(first.wr_id(), 11);
        let mut keys = VecDeque::from([first.posted().unwrap()]);
        let second = post();
        let early = completion(second.wr_id(), 22);
        registry.dispatch(Direction::Send, early).unwrap();
        keys.push_back(second.posted().unwrap());
        let control = registry.try_register(Probe(Arc::new(()))).unwrap();
        assert_ne!(control.wr_id(), early.wr_id());
        assert!(registry.dispatch(Direction::Send, early).is_err());
        let stale = Arc::new(Signal::default());
        let current = Arc::new(Signal::default());
        for signal in [&stale, &current] {
            let waker = Waker::from(signal.clone());
            assert!(
                lane.poll_front(&mut keys, &mut Context::from_waker(&waker))
                    .is_pending()
            );
        }
        registry.dispatch(Direction::Send, wc).unwrap();
        assert!(!stale.0.load(Ordering::Acquire));
        assert!(current.0.load(Ordering::Acquire));
        let control_wc = completion(control.wr_id(), 33);
        let ticket = control.posted().unwrap();
        registry.dispatch(Direction::Send, control_wc).unwrap();
        assert!(matches!(
            registry.try_register_lane(&lane, Probe(Arc::new(()))),
            Err((Error::UncollectedResults, _))
        ));
        let mut cx = Context::from_waker(Waker::noop());
        for expected in [11, 22] {
            let std::task::Poll::Ready((result, _)) = lane.poll_front(&mut keys, &mut cx) else {
                panic!("lost completion");
            };
            assert_eq!(result.unwrap(), expected);
        }
        assert_eq!(ticket.now_or_never().unwrap().0.unwrap(), 33);
        post().unposted().unwrap();
    }

    #[test]
    fn lane_rejection_reuses_storage_but_uncertain_post_keeps_input() {
        let registry = registry(1, 1);
        let lane = registry.lane::<Probe>(1).unwrap();
        let input = Arc::new(());
        let weak = Arc::downgrade(&input);
        let first = registry.try_register_lane(&lane, Probe(input)).unwrap();
        let stale = completion(first.wr_id(), 0);
        let retry = registry
            .try_register_lane(&lane, first.unposted().unwrap())
            .unwrap();
        assert!(registry.dispatch(Direction::Send, stale).is_err());
        let wc = completion(retry.wr_id(), 0);
        retry.uncertain().unwrap();
        registry.stop();
        assert!(registry.only_uncertain());
        assert!(weak.upgrade().is_some());
        registry.dispatch(Direction::Send, wc).unwrap();
        assert!(weak.upgrade().is_none());
        assert!(registry.drained());
    }

    #[test]
    fn lane_drop_detaches_only_its_own_inflight_operations() {
        let registry = registry(3, 3);
        let lane = registry.lane::<Probe>(2).unwrap();
        let control = registry.try_register(Probe(Arc::new(()))).unwrap();
        let control_wc = completion(control.wr_id(), 9);
        let ticket = control.posted().unwrap();
        let input = Arc::new(());
        let post = || {
            registry
                .try_register_lane(&lane, Probe(input.clone()))
                .unwrap()
        };
        let first = post();
        let ready = completion(first.wr_id(), 0);
        let _first = first.posted().unwrap();
        registry.dispatch(Direction::Send, ready).unwrap();
        let second = post();
        let pending = completion(second.wr_id(), 0);
        let _second = second.posted().unwrap();
        drop(lane);
        assert_eq!(Arc::strong_count(&input), 2);
        registry.dispatch(Direction::Send, pending).unwrap();
        assert_eq!(Arc::strong_count(&input), 1);
        registry.dispatch(Direction::Send, control_wc).unwrap();
        assert_eq!(ticket.now_or_never().unwrap().0.unwrap(), 9);
        assert_eq!(registry.send.lock().unwrap().retained, 0);
    }

    #[test]
    fn lane_preserves_terminal_errors_after_route_retirement() {
        let registry = registry(1, 1);
        let lane = registry.lane::<Probe>(1).unwrap();
        let post = registry
            .try_register_lane(&lane, Probe(Arc::new(())))
            .unwrap();
        let mut wc = completion(post.wr_id(), 0);
        wc.inner.status = rdma_io_sys::IBV_WC_WR_FLUSH_ERR;
        wc.inner.vendor_err = 42;
        let mut keys = VecDeque::from([post.posted().unwrap()]);
        registry.stop();
        registry.dispatch(Direction::Send, wc).unwrap();
        assert!(registry.drained());
        drop(registry);
        let mut cx = Context::from_waker(Waker::noop());
        assert!(matches!(
            lane.poll_front(&mut keys, &mut cx),
            std::task::Poll::Ready((
                Err(Error::WorkCompletion {
                    status: rdma_io_sys::IBV_WC_WR_FLUSH_ERR,
                    vendor_err: 42,
                }),
                _
            ))
        ));
    }

    #[test_log::test]
    fn atomic_results_require_credit_and_a_matching_full_completion() {
        use crate::v3::{RdmaBuf, RdmaBufMut, RegisteredBuf, RemoteAccess, RemoteRegion, op};

        let pd = require_rdma_device!().alloc_pd().unwrap();
        let registry = registry(2, 2);
        let remote = RemoteRegion::new(0, 1, 8, RemoteAccess::Atomic).unwrap();
        let mut buf = RegisteredBuf::register(&pd, vec![0; 8]).unwrap();
        buf.set_len(0).unwrap();
        let op = op::CompareAndSwap::new(buf, remote, 0, 0, 1);
        let Err((Error::InvalidArg(_), op)) = registry.try_register(op) else {
            panic!("CAS must not post with zero negotiated credits");
        };
        registry.set_read_limit(1);
        let mut buf = op.into_inner();
        for (opcode, len) in [
            (rdma_io_sys::IBV_WC_FETCH_ADD, 8),
            (rdma_io_sys::IBV_WC_COMP_SWAP, 4),
        ] {
            let post = registry
                .try_register(op::CompareAndSwap::new(buf, remote, 0, 0, 1))
                .unwrap_or_else(|(e, _)| panic!("{e}"));
            let mut wc = completion(post.wr_id(), len);
            wc.inner.opcode = opcode;
            let ticket = post.posted().unwrap();
            registry.dispatch(Direction::Send, wc).unwrap();
            let (result, returned) = ticket.now_or_never().unwrap();
            assert!(matches!(result, Err(Error::ConnectionFault(_))));
            assert!(returned.is_empty());
            buf = returned;
        }
    }

    #[test_log::test]
    fn read_waiters_do_not_block_other_send_work() {
        use crate::v3::{RdmaBuf, RdmaBufMut, RegisteredBuf, RemoteAccess, RemoteRegion, op};

        let pd = require_rdma_device!().alloc_pd().unwrap();
        let registry = registry(2, 3);
        let remote = RemoteRegion::new(0, 1, 4, RemoteAccess::ReadWrite).unwrap();
        let read = || {
            let mut buf = RegisteredBuf::register(&pd, vec![0; 4]).unwrap();
            buf.set_len(0).unwrap();
            op::Read::new(buf, remote, 0)
        };
        assert!(matches!(
            registry.try_register(read()),
            Err((Error::InvalidArg(_), _))
        ));
        registry.set_read_limit(1);
        let first = registry
            .try_register(read())
            .unwrap_or_else(|(e, _)| panic!("{e}"));
        let other = registry.try_register(Probe(Arc::new(()))).unwrap();
        let mut waiting = Box::pin(registry.register(read()));
        assert!(waiting.as_mut().now_or_never().is_none());
        let mut send = Box::pin(registry.register(Probe(Arc::new(()))));
        let signal = Arc::new(Signal::default());
        let waker = Waker::from(signal.clone());
        assert!(
            send.as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        other.unposted().unwrap();
        assert!(signal.0.load(Ordering::Acquire));
        let send = send.now_or_never().unwrap().unwrap();
        assert!(waiting.as_mut().now_or_never().is_none());
        first.unposted().unwrap();
        let next = waiting
            .now_or_never()
            .unwrap()
            .unwrap_or_else(|(e, _)| panic!("{e}"));
        let mut short = completion(next.wr_id(), 3);
        short.inner.opcode = rdma_io_sys::IBV_WC_RDMA_READ;
        registry.dispatch(Direction::Send, short).unwrap();
        assert!(matches!(
            registry.try_register(read()),
            Err((Error::WouldBlock, _))
        ));
        let ticket = next.posted().unwrap();
        let retry = registry
            .try_register(read())
            .unwrap_or_else(|(e, _)| panic!("{e}"));
        let (result, buf) = ticket.now_or_never().unwrap();
        assert!(matches!(result, Err(Error::ConnectionFault(_))));
        assert!(buf.is_empty());
        retry.unposted().unwrap();
        send.unposted().unwrap();
    }

    #[test]
    fn shutdown_waits_for_post_resolution_even_without_a_future_cq_event() {
        for early in [true, false] {
            let registry = registry(1, 1);
            let posting = registry.try_register(Probe(Arc::new(()))).unwrap();
            let signal = Arc::new(Signal::default());
            let waker = Waker::from(signal.clone());
            let mut cx = Context::from_waker(&waker);
            if early {
                registry
                    .dispatch(Direction::Send, completion(posting.wr_id(), 8))
                    .unwrap();
            }
            assert!(!registry.quiesce(Direction::Send, &mut cx, false).unwrap());
            if early {
                let ticket = posting.posted().unwrap();
                assert_eq!(ticket.now_or_never().unwrap().0.unwrap(), 8);
            } else {
                posting.unposted().unwrap();
            }
            assert!(signal.0.load(Ordering::Acquire));
            assert!(registry.quiesce(Direction::Send, &mut cx, true).unwrap());
        }
    }

    #[test]
    fn contradictory_rejection_wakes_shutdown_with_a_fault() {
        let registry = registry(1, 1);
        let posting = registry.try_register(Probe(Arc::new(()))).unwrap();
        registry
            .dispatch(Direction::Send, completion(posting.wr_id(), 4))
            .unwrap();
        let signal = Arc::new(Signal::default());
        let waker = Waker::from(signal.clone());
        let mut cx = Context::from_waker(&waker);
        assert!(!registry.quiesce(Direction::Send, &mut cx, false).unwrap());
        assert!(matches!(posting.unposted(), Err(Error::ConnectionFault(_))));
        assert!(signal.0.load(Ordering::Acquire));
        assert!(matches!(
            registry.quiesce(Direction::Send, &mut cx, false),
            Err(Error::ConnectionFault(_))
        ));
        // No DMA was issued for the probe. Release it rather than leaking a
        // deliberately disputed test entry in the registry's quarantine.
        registry.send.lock().unwrap().slots[0].entry.take();
    }

    #[test]
    fn abort_can_flush_a_send_that_blocks_graceful_drain() {
        let registry = registry(1, 1);
        let posting = registry.try_register(Probe(Arc::new(()))).unwrap();
        let wc = completion(posting.wr_id(), 0);
        drop(posting.posted().unwrap());
        let mut cx = Context::from_waker(Waker::noop());
        assert!(!registry.quiesce(Direction::Send, &mut cx, true).unwrap());
        assert!(registry.quiesce(Direction::Send, &mut cx, false).unwrap());
        assert!(registry.quiesce(Direction::Recv, &mut cx, false).unwrap());
        assert!(!registry.drained());
        registry.dispatch(Direction::Send, wc).unwrap();
        assert!(registry.drained());
    }

    #[test]
    fn cancellation_after_capacity_wakeup_passes_progress_to_next_waiter() {
        let registry = registry(1, 1);
        let held = registry.try_register(Probe(Arc::new(()))).unwrap();
        let input = Arc::new(());
        let mut first = Box::pin(registry.register(Probe(input.clone())));
        let mut second = Box::pin(registry.register(Probe(Arc::new(()))));
        let signal = Arc::new(Signal::default());
        let waker = Waker::from(signal.clone());
        assert!(first.as_mut().now_or_never().is_none());
        assert!(
            second
                .as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        held.unposted().unwrap();
        assert!(!signal.0.load(Ordering::Acquire));
        drop(first);
        assert_eq!(Arc::strong_count(&input), 1);
        assert!(signal.0.load(Ordering::Acquire));
        second.now_or_never().unwrap().unwrap().unposted().unwrap();
    }

    #[test]
    fn completed_tickets_report_exhaustion_until_collected_or_dropped() {
        let registry = registry(2, 1);
        let posting = registry.try_register(Probe(Arc::new(()))).unwrap();
        let wc = completion(posting.wr_id(), 12);
        let ticket = posting.posted().unwrap();
        let input = Arc::new(());
        let mut waiting = Box::pin(registry.register(Probe(input.clone())));
        let signal = Arc::new(Signal::default());
        let waker = Waker::from(signal.clone());
        assert!(
            waiting
                .as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        assert!(matches!(
            registry.try_register(Probe(Arc::new(()))),
            Err((Error::WouldBlock, _))
        ));
        registry.dispatch(Direction::Send, wc).unwrap();
        assert!(signal.0.load(Ordering::Acquire));
        let Some(Err((Error::UncollectedResults, op))) = waiting.now_or_never() else {
            panic!("a waiter must not depend on collection of its own tickets");
        };
        assert!(Arc::ptr_eq(&input, &op.0));
        let Err((Error::UncollectedResults, op)) = registry.try_register(op) else {
            panic!("immediate admission must report the same result limit");
        };
        assert_eq!(ticket.now_or_never().unwrap().0.unwrap(), 12);
        let next = registry.register(op).now_or_never().unwrap().unwrap();
        let wc = completion(next.wr_id(), 13);
        let ticket = next.posted().unwrap();
        registry.dispatch(Direction::Send, wc).unwrap();
        drop(ticket);
        registry
            .try_register(Probe(input))
            .unwrap()
            .unposted()
            .unwrap();
    }

    #[test]
    fn dropping_old_ticket_releases_budget_without_detaching_reused_slot() {
        let registry = registry(2, 2);
        let first = registry.try_register(Probe(Arc::new(()))).unwrap();
        let wc = completion(first.wr_id(), 1);
        let old = first.posted().unwrap();
        registry.dispatch(Direction::Send, wc).unwrap();
        let next = registry.try_register(Probe(Arc::new(()))).unwrap();
        let wc = completion(next.wr_id(), 2);
        let current = next.posted().unwrap();
        let mut waiting = Box::pin(registry.register(Probe(Arc::new(()))));
        let signal = Arc::new(Signal::default());
        let waker = Waker::from(signal.clone());
        assert!(
            waiting
                .as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        std::thread::spawn(move || drop(old)).join().unwrap();
        assert!(signal.0.load(Ordering::Acquire));
        let third = waiting.now_or_never().unwrap().unwrap();
        registry.dispatch(Direction::Send, wc).unwrap();
        assert!(matches!(
            registry.try_register(Probe(Arc::new(()))),
            Err((Error::WouldBlock, _))
        ));
        assert_eq!(current.now_or_never().unwrap().0.unwrap(), 2);
        third.unposted().unwrap();
    }

    #[test]
    fn stopping_admission_wakes_all_and_preserves_accepted_work() {
        let registry = registry(1, 2);
        let posting = registry.try_register(Probe(Arc::new(()))).unwrap();
        let wc = completion(posting.wr_id(), 9);
        let ticket = posting.posted().unwrap();
        let mut waiters = Vec::new();
        for _ in 0..2 {
            let mut pending = Box::pin(registry.register(Probe(Arc::new(()))));
            let signal = Arc::new(Signal::default());
            let waker = Waker::from(signal.clone());
            assert!(
                pending
                    .as_mut()
                    .poll(&mut Context::from_waker(&waker))
                    .is_pending()
            );
            waiters.push((pending, signal));
        }
        registry.stop_admission(Direction::Send);
        for (pending, signal) in waiters {
            assert!(signal.0.load(Ordering::Acquire));
            assert!(matches!(
                pending.now_or_never(),
                Some(Err((Error::ConnectionFault(_), _)))
            ));
        }
        registry.dispatch(Direction::Send, wc).unwrap();
        assert_eq!(ticket.now_or_never().unwrap().0.unwrap(), 9);
        assert!(matches!(
            registry.try_register(Probe(Arc::new(()))),
            Err((Error::ConnectionFault(_), _))
        ));
    }
}
