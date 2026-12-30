use std::collections::VecDeque;
use std::sync::{Arc, Mutex, TryLockError};

use futures::channel::oneshot;
use futures::future::FusedFuture;

use crate::{Error, Result};

struct Slots {
    free: Vec<usize>,
    waiters: VecDeque<oneshot::Sender<Slot>>,
}

/// Each index is either free or owned by one non-cloneable Slot, including
/// while that Slot is in transit to a waiter.
#[derive(Clone)]
pub(super) struct SlotPool(Arc<Mutex<Slots>>);

impl SlotPool {
    pub(super) fn new(count: usize) -> Self {
        Self(Arc::new(Mutex::new(Slots {
            free: (0..count).rev().collect(),
            waiters: VecDeque::new(),
        })))
    }

    pub(super) fn available(&self) -> usize {
        self.0.lock().unwrap().free.len()
    }

    pub(super) async fn acquire(&self) -> Slot {
        let mut waiter = {
            let mut slots = self.0.lock().unwrap();
            if let Some(index) = slots.free.pop() {
                return self.lease(index);
            }
            let (sender, receiver) = oneshot::channel();
            slots.waiters.push_back(sender);
            Waiter {
                pool: self,
                receiver,
            }
        };
        (&mut waiter.receiver)
            .await
            .expect("pool retains waiting senders")
    }

    pub(super) fn try_acquire(&self) -> Result<Slot> {
        let mut slots = match self.0.try_lock() {
            Ok(slots) => slots,
            Err(TryLockError::WouldBlock) => return Err(Error::WouldBlock),
            Err(TryLockError::Poisoned(err)) => panic!("buffer pool poisoned: {err}"),
        };
        slots
            .free
            .pop()
            .map(|index| self.lease(index))
            .ok_or(Error::WouldBlock)
    }

    fn lease(&self, index: usize) -> Slot {
        Slot {
            pool: Some(self.clone()),
            index,
        }
    }
}

struct Waiter<'a> {
    pool: &'a SlotPool,
    receiver: oneshot::Receiver<Slot>,
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        if self.receiver.is_terminated() {
            return;
        }
        // If already handed off, dropping the receiver returns its Slot.
        let mut slots = self.pool.0.lock().unwrap();
        let pos = slots
            .waiters
            .iter()
            .position(|s| s.is_connected_to(&self.receiver));
        let sender = pos.and_then(|i| slots.waiters.remove(i));
        drop(slots);
        // Dropping a sender can invoke the receiver's waker.
        drop(sender);
    }
}

pub(super) struct Slot {
    // Taken only when Drop transfers ownership to another waiter.
    pool: Option<SlotPool>,
    index: usize,
}

impl Slot {
    pub(super) fn index(&self) -> usize {
        self.index
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        while let Some(pool) = self.pool.take() {
            let waiter = {
                let mut slots = pool.0.lock().unwrap();
                let Some(waiter) = slots.waiters.pop_front() else {
                    slots.free.push(self.index);
                    return;
                };
                waiter
            };
            // Wake outside the lock. If cancellation raced delivery, retry
            // with the same lease rather than recursively dropping it.
            let slot = Slot {
                pool: Some(pool),
                index: self.index,
            };
            match waiter.send(slot) {
                Ok(()) => return,
                Err(mut slot) => self.pool = slot.pool.take(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::{Context, Poll, Wake, Waker};

    #[test]
    fn only_returned_indices_can_be_reused() {
        let pool = SlotPool::new(2);
        let first = pool.try_acquire().unwrap();
        let second = pool.try_acquire().unwrap();
        assert_ne!(first.index(), second.index());
        assert!(matches!(pool.try_acquire(), Err(Error::WouldBlock)));
        let index = first.index();
        std::thread::spawn(move || drop(first)).join().unwrap();
        let next = pool.try_acquire().unwrap();
        assert_eq!(next.index(), index);
        assert_eq!(pool.available(), 0);
    }

    #[derive(Default)]
    struct Signal(AtomicBool);

    impl Wake for Signal {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::Release);
        }
    }

    #[test]
    fn cancelling_queued_waiter_does_not_block_other_acquirers() {
        let pool = SlotPool::new(2);
        let a = pool.try_acquire().unwrap();
        let b = pool.try_acquire().unwrap();
        let mut first = Box::pin(pool.acquire());
        let mut cancelled = Box::pin(pool.acquire());
        let mut last = std::pin::pin!(pool.acquire());
        let mut cx = Context::from_waker(Waker::noop());
        assert!(first.as_mut().poll(&mut cx).is_pending());
        assert!(cancelled.as_mut().poll(&mut cx).is_pending());
        assert!(last.as_mut().poll(&mut cx).is_pending());
        drop(cancelled);
        drop((a, b));
        // The first waiter need not be polled for the last one to progress.
        let Poll::Ready(slot) = last.as_mut().poll(&mut cx) else {
            panic!("second available lease was not delivered");
        };
        assert!(matches!(pool.try_acquire(), Err(Error::WouldBlock)));
        drop((first, slot));
        assert_eq!(pool.available(), 2);
    }

    #[test]
    fn cancelling_notified_waiter_passes_slot_to_next() {
        let pool = SlotPool::new(1);
        let held = pool.try_acquire().unwrap();
        let mut first = Box::pin(pool.acquire());
        let mut second = std::pin::pin!(pool.acquire());
        let signal = Arc::new(Signal::default());
        let waker = Waker::from(signal.clone());
        let mut cx = Context::from_waker(&waker);
        assert!(
            first
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        assert!(second.as_mut().poll(&mut cx).is_pending());
        drop(held);
        drop(first);
        assert!(signal.0.load(Ordering::Acquire));
        let Poll::Ready(slot) = second.as_mut().poll(&mut cx) else {
            panic!("returned slot was not delivered");
        };
        assert_eq!(pool.available(), 0);
        drop(slot);
        assert_eq!(pool.available(), 1);
    }
}
