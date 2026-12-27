//! Bounded results for a single stream consumer. Routing slots can be reused
//! as soon as a CQE arrives, independently of these ordered result slots.

use super::*;
use crate::v3::{RegisteredBuf, op, op::private::Terminal};
use std::marker::PhantomData;
use std::task::Poll;

pub(in crate::v3) enum Stored {
    Write(op::Write<RegisteredBuf>),
    SegmentedWrite(op::Write<op::WriteBuffers>),
    Recv(op::Recv<RegisteredBuf>),
    #[cfg(test)]
    Probe(op::tests::Probe),
}

pub(in crate::v3) trait LaneOp: Operation {
    fn store(self) -> Stored;
    fn recover(input: Stored) -> Self;
}

macro_rules! lane_op {
    ($op:ty, $kind:ident) => {
        impl LaneOp for $op {
            fn store(self) -> Stored {
                Stored::$kind(self)
            }

            fn recover(input: Stored) -> Self {
                let Stored::$kind(op) = input else {
                    unreachable!("one operation type per lane")
                };
                op
            }
        }
    };
}

lane_op!(op::Write<RegisteredBuf>, Write);
lane_op!(op::Write<op::WriteBuffers>, SegmentedWrite);
lane_op!(op::Recv<RegisteredBuf>, Recv);
#[cfg(test)]
lane_op!(op::tests::Probe, Probe);

struct Record {
    input: Stored,
    ready: Option<WorkCompletion>,
}

pub(super) struct LaneState {
    records: Box<[Option<Record>]>,
    free: Vec<usize>,
    waiting: Option<(usize, Waker)>,
}

impl LaneState {
    pub(super) fn remove(&mut self, index: usize) -> Stored {
        self.free.push(index);
        self.records[index].take().expect("live lane slot").input
    }

    pub(super) fn complete(&mut self, index: usize, wc: WorkCompletion) -> Option<Waker> {
        self.records[index].as_mut().expect("live lane slot").ready = Some(wc);
        self.waiting
            .take_if(|(key, _)| *key == index)
            .map(|(_, w)| w)
    }
}

#[must_use = "keep accepted keys in posting order until collection"]
pub(in crate::v3) struct LaneKey<Op> {
    index: usize,
    op: PhantomData<fn() -> Op>,
}

impl<Op: LaneOp> Token for LaneKey<Op> {
    type Op = Op;

    fn accept(self, _: impl FnOnce() -> Receipt) -> Self {
        self
    }

    fn recover(self, input: Option<Stored>) -> Op {
        Op::recover(input.expect("rejected lane operation"))
    }
}

pub(in crate::v3) struct Lane<Op> {
    queue: Queue,
    op: PhantomData<fn() -> Op>,
}

impl Registry {
    pub(in crate::v3) fn lane<Op: LaneOp>(&self, depth: usize) -> Result<Lane<Op>> {
        let queue = self.table(Op::DIRECTION);
        let mut table = queue.lock().unwrap();
        if table.closed
            || table.lane.is_some()
            || depth == 0
            || depth > table.slots.len().min(table.operation_limit)
        {
            return Err(Error::InvalidArg("invalid or duplicate stream lane".into()));
        }
        table.lane = Some(Box::new(LaneState {
            records: (0..depth).map(|_| None).collect(),
            free: (0..depth).rev().collect(),
            waiting: None,
        }));
        Ok(Lane {
            queue: queue.clone(),
            op: PhantomData,
        })
    }

    pub(in crate::v3) fn try_register_lane<Op: LaneOp>(
        &self,
        lane: &Lane<Op>,
        op: Op,
    ) -> Admission<'_, Op, LaneKey<Op>> {
        let queue = self.table(Op::DIRECTION);
        if !Arc::ptr_eq(queue, &lane.queue) {
            return Err((
                Error::ConnectionFault("stream lane belongs to another QP"),
                op,
            ));
        }
        let mut table = match Table::try_admit(queue, Op::USES_READ_CREDIT) {
            Ok(table) => table,
            Err(error) => return Err((error, op)),
        };
        let state = table.lane.as_mut().unwrap();
        let Some(index) = state.free.pop() else {
            return Err((Error::WouldBlock, op));
        };
        state.records[index] = Some(Record {
            input: op.store(),
            ready: None,
        });
        let key = LaneKey {
            index,
            op: PhantomData,
        };
        Ok(table.route(queue, Target::Lane(index), key, Op::USES_READ_CREDIT))
    }
}

impl<Op: LaneOp> Lane<Op> {
    pub(in crate::v3) fn poll_front(
        &self,
        keys: &mut VecDeque<LaneKey<Op>>,
        cx: &mut Context<'_>,
    ) -> Poll<Op::Output> {
        let index = keys.front().expect("nonempty stream queue").index;
        let mut table = self.queue.lock().unwrap();
        let state = table.lane.as_mut().unwrap();
        let Some(wc) = state.records[index].as_ref().expect("live lane slot").ready else {
            if !state
                .waiting
                .as_ref()
                .is_some_and(|(key, w)| *key == index && w.will_wake(cx.waker()))
            {
                let old = state.waiting.replace((index, cx.waker().clone()));
                drop(table);
                drop(old);
            }
            return Poll::Pending;
        };
        let input = state.remove(index);
        table.retained -= 1;
        let waiting = !table.waiters.is_empty();
        drop(table);
        keys.pop_front();
        if waiting {
            notify(&self.queue);
        }
        Poll::Ready(Op::recover(input).finish(Terminal::from_wc(wc)))
    }
}

impl<Op> Drop for Lane<Op> {
    fn drop(&mut self) {
        let mut table = self.queue.lock().unwrap();
        for slot in &mut table.slots {
            if let Some(entry) = &mut slot.entry
                && matches!(entry.target, Target::Lane(_))
            {
                entry.detached = true;
            }
        }
        let state = table.lane.as_mut().unwrap();
        let waker = state.waiting.take();
        let mut ready = Vec::new();
        for record in &mut state.records {
            if record.as_ref().is_some_and(|r| r.ready.is_some()) {
                ready.push(record.take().unwrap());
            }
        }
        table.retained -= ready.len();
        let waiting = !ready.is_empty() && !table.waiters.is_empty();
        drop(table);
        drop(waker);
        drop(ready);
        if waiting {
            notify(&self.queue);
        }
    }
}
