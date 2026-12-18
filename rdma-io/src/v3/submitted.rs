use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use super::Operation;
use super::op::private::Terminal;
use super::registry::Receipt;
use crate::wc::WorkCompletion;
use crate::{Error, Result};

enum Completion {
    Pending(Option<Waker>),
    Ready(Terminal),
    Collected,
}

struct State<Op> {
    operation: Option<Op>,
    completion: Completion,
}

pub(super) struct OpCell<Op>(Mutex<State<Op>>);

impl<Op: Operation> OpCell<Op> {
    pub(super) fn new(operation: Op) -> (Arc<Self>, Submitted<Op>) {
        let cell = Arc::new(Self(Mutex::new(State {
            operation: Some(operation),
            completion: Completion::Pending(None),
        })));
        let ticket = Submitted {
            cell: Some(cell.clone()),
            receipt: None,
        };
        (cell, ticket)
    }
}

pub(super) trait Complete: Send + Sync {
    /// Publish only a matched terminal completion, never a timeout or disconnect.
    fn complete(&self, wc: WorkCompletion) -> Result<()>;
}

impl<Op: Operation> Complete for OpCell<Op> {
    fn complete(&self, wc: WorkCompletion) -> Result<()> {
        let waker = {
            let mut state = self.0.lock().unwrap();
            let Completion::Pending(waker) = &mut state.completion else {
                return Err(Error::ConnectionFault("duplicate operation completion"));
            };
            let waker = waker.take();
            let result = if wc.is_success() {
                Ok(wc)
            } else {
                Err(Error::WorkCompletion {
                    status: wc.status_raw(),
                    vendor_err: wc.vendor_err(),
                })
            };
            state.completion = Completion::Ready(Terminal(result));
            waker
        };
        if let Some(waker) = waker {
            waker.wake();
        }
        Ok(())
    }
}

/// The single right to collect an accepted operation's output.
///
/// Dropping this ticket detaches the waiter; it does not withdraw the work
/// request or return its buffer while the device may still access it.
#[must_use = "dropping the ticket detaches the operation"]
pub struct Submitted<Op: Operation> {
    cell: Option<Arc<OpCell<Op>>>,
    receipt: Option<Receipt>,
}

impl<Op: Operation> Submitted<Op> {
    pub(super) fn accepted(mut self, receipt: Receipt) -> Self {
        self.receipt = Some(receipt);
        self
    }

    /// Only after a confirmed post failure and removal of the registry reference.
    pub(super) fn into_unposted(mut self) -> Op {
        let cell = self.cell.take().expect("ticket already collected");
        let cell = Arc::try_unwrap(cell).unwrap_or_else(|_| panic!("operation still registered"));
        let state = cell.0.into_inner().unwrap();
        assert!(matches!(state.completion, Completion::Pending(None)));
        state.operation.expect("operation already taken")
    }
}

impl<Op: Operation> Future for Submitted<Op> {
    type Output = Op::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let cell = self.cell.as_ref().expect("polled a collected operation");
        let mut state = cell.0.lock().unwrap();
        if let Completion::Pending(waker) = &mut state.completion {
            if !waker.as_ref().is_some_and(|w| w.will_wake(cx.waker())) {
                let old = waker.replace(cx.waker().clone());
                drop(state);
                drop(old);
            }
            return Poll::Pending;
        }
        let Completion::Ready(result) =
            std::mem::replace(&mut state.completion, Completion::Collected)
        else {
            unreachable!("only the ticket can collect a result");
        };
        let op = state.operation.take().expect("operation already taken");
        drop(state);
        self.cell = None;
        self.receipt = None;
        Poll::Ready(op.finish(result))
    }
}

impl<Op: Operation> Drop for Submitted<Op> {
    fn drop(&mut self) {
        if let Some(cell) = &self.cell {
            let mut state = cell.0.lock().unwrap();
            if let Completion::Pending(waker) = &mut state.completion {
                let old = waker.take();
                drop(state);
                drop(old);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v3::op::tests::Probe;
    use futures::FutureExt;
    use std::sync::Weak;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::Wake;

    struct Signal {
        cell: Weak<OpCell<Probe>>,
        woken: AtomicBool,
    }

    impl Wake for Signal {
        fn wake(self: Arc<Self>) {
            assert!(self.cell.upgrade().unwrap().0.try_lock().is_ok());
            self.woken.store(true, Ordering::Release);
        }
    }

    #[test]
    fn early_error_preserves_input_and_rejects_duplicate_completion() {
        let input = Arc::new(());
        let (driver, ticket) = OpCell::new(Probe(input.clone()));
        let mut wc = WorkCompletion::default();
        wc.inner.status = rdma_io_sys::IBV_WC_WR_FLUSH_ERR;
        wc.inner.vendor_err = 0x42;
        driver.complete(wc).unwrap();
        assert!(driver.complete(WorkCompletion::default()).is_err());
        let (result, returned) = ticket.now_or_never().unwrap();
        assert!(matches!(
            result,
            Err(Error::WorkCompletion {
                status: rdma_io_sys::IBV_WC_WR_FLUSH_ERR,
                vendor_err: 0x42,
            })
        ));
        assert!(Arc::ptr_eq(&input, &returned));
        assert!(driver.complete(wc).is_err());
    }

    #[test]
    fn cross_thread_completion_wakes_only_latest_waiter_after_unlock() {
        let (driver, mut ticket) = OpCell::new(Probe(Arc::new(())));
        let signal = || {
            Arc::new(Signal {
                cell: Arc::downgrade(&driver),
                woken: AtomicBool::new(false),
            })
        };
        let first = signal();
        let last = signal();
        for waiter in [&first, &last] {
            let waker = Waker::from(waiter.clone());
            assert!(
                Pin::new(&mut ticket)
                    .poll(&mut Context::from_waker(&waker))
                    .is_pending()
            );
        }
        std::thread::spawn(move || {
            let mut wc = WorkCompletion::default();
            wc.inner.byte_len = 31;
            driver.complete(wc).unwrap();
        })
        .join()
        .unwrap();
        assert!(!first.woken.load(Ordering::Acquire));
        assert!(last.woken.load(Ordering::Acquire));
        let (result, _) = std::thread::spawn(move || ticket.now_or_never().unwrap())
            .join()
            .unwrap();
        assert_eq!(result.unwrap(), 31);
    }

    #[test]
    fn detaching_releases_waker_but_not_in_flight_input() {
        let input = Arc::new(());
        let weak = Arc::downgrade(&input);
        let (driver, mut ticket) = OpCell::new(Probe(input));
        let signal = Arc::new(Signal {
            cell: Arc::downgrade(&driver),
            woken: AtomicBool::new(false),
        });
        let waker = Waker::from(signal.clone());
        assert!(
            Pin::new(&mut ticket)
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        drop(waker);
        drop(ticket);
        assert_eq!(Arc::strong_count(&signal), 1);
        assert!(weak.upgrade().is_some());
        driver.complete(WorkCompletion::default()).unwrap();
        drop(driver);
        assert!(weak.upgrade().is_none());
        assert!(!signal.woken.load(Ordering::Acquire));
    }

    #[test_log::test]
    fn registered_lease_survives_receive_send_and_detach() {
        use crate::v3::op::private::Direction;
        use crate::v3::registry::{Limits, Registry};
        use crate::v3::{PoolConfig, RdmaBuf, RecvEvent, RegisteredBufPool, op};

        let pd = require_rdma_device!().alloc_pd().unwrap();
        let pool = RegisteredBufPool::new(
            &pd,
            PoolConfig {
                buffer_size: 64,
                buffer_count: 2,
            },
        )
        .unwrap();
        let limits = Limits {
            depth: 1,
            operations: 1,
        };
        let registry = Registry::new(42, limits, limits);
        let posting = registry
            .try_register(op::Recv::new(pool.try_acquire().unwrap()))
            .unwrap_or_else(|_| panic!("receive table unexpectedly full"));
        let concurrent_send = registry
            .try_register(op::Send::new(pool.try_acquire().unwrap()))
            .unwrap_or_else(|_| panic!("receive consumed send capacity"));
        let mut wc = WorkCompletion::default();
        wc.inner.qp_num = 42;
        wc.inner.wr_id = posting.wr_id();
        wc.inner.opcode = rdma_io_sys::IBV_WC_RECV;
        wc.inner.byte_len = 12;
        // Both queues have a live first-generation slot at index zero.
        assert!(registry.dispatch(Direction::Send, wc).is_err());
        drop(concurrent_send.unposted().unwrap());
        registry.dispatch(Direction::Recv, wc).unwrap();
        let recv = posting.posted().unwrap();
        let (result, buf) = recv.now_or_never().unwrap();
        assert_eq!(result.unwrap(), RecvEvent::Message { len: 12, imm: None });
        assert_eq!(buf.len(), 12);

        let posting = registry
            .try_register(op::Send::new(buf))
            .unwrap_or_else(|_| panic!("send table unexpectedly full"));
        wc.inner.wr_id = posting.wr_id();
        let send = posting.posted().unwrap();
        // Failed completions must route without trusting the stale receive opcode.
        wc.inner.status = rdma_io_sys::IBV_WC_WR_FLUSH_ERR;
        registry.dispatch(Direction::Send, wc).unwrap();
        let (result, buf) = send.now_or_never().unwrap();
        assert!(matches!(result, Err(Error::WorkCompletion { .. })));
        assert_eq!(buf.len(), 12);

        let posting = registry
            .try_register(op::Send::new(buf))
            .unwrap_or_else(|_| panic!("send slot was not released"));
        wc.inner.wr_id = posting.wr_id();
        drop(posting.posted().unwrap());
        assert_eq!(pool.available(), 1);
        wc.inner.status = rdma_io_sys::IBV_WC_SUCCESS;
        wc.inner.opcode = rdma_io_sys::IBV_WC_SEND;
        registry.dispatch(Direction::Send, wc).unwrap();
        assert_eq!(pool.available(), 2);
    }
}
