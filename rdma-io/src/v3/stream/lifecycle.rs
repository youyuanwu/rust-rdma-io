//! Connection outcome and application release are independent: a connection
//! can retire while the application still has unread data.
#![forbid(unsafe_code)]

use std::pin::Pin;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::task::{Context, Poll};
use std::time::Instant;

use futures::task::AtomicWaker;

const ACTIVE: u8 = 0;
const ABORTED: u8 = 1;
const FINISHED: u8 = 2;

#[derive(Default)]
pub(super) struct Lifecycle {
    outcome: AtomicU8,
    pub progress: AtomicWaker,
    released: Arc<OnceLock<Instant>>,
    observers: Observers,
}

impl Lifecycle {
    pub fn aborted(&self) -> bool {
        self.outcome.load(Ordering::Acquire) == ABORTED
    }

    pub fn abort(&self) -> bool {
        if !self.commit(ABORTED) {
            return false;
        }
        self.progress.wake();
        true
    }

    pub fn finish(&self) -> bool {
        self.commit(FINISHED)
    }

    pub fn is_released(&self) -> bool {
        self.released.get().is_some()
    }

    pub fn released(&self) -> impl Future<Output = Instant> + Send + 'static + use<> {
        let observer = Arc::new(AtomicWaker::new());
        self.observers.register(&observer);
        Released {
            at: self.released.clone(),
            observer,
        }
    }

    fn commit(&self, outcome: u8) -> bool {
        self.outcome
            .compare_exchange(ACTIVE, outcome, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    // Only the application stream publishes release, never a split half.
    pub fn release(&self) {
        if std::thread::panicking() {
            self.commit(ABORTED);
        }
        if self.released.set(Instant::now()).is_ok() {
            self.progress.wake();
            self.observers.release();
        }
    }
}

#[derive(Default)]
struct Observers {
    registrations: AtomicUsize,
    waiters: Mutex<Vec<Weak<AtomicWaker>>>,
}

impl Observers {
    // Closing registration hands notification to the last racing registrant.
    // Drop never waits for a registration lock or allocates a waiter list.
    const CLOSED: usize = 1 << (usize::BITS - 1);

    fn register(&self, observer: &Arc<AtomicWaker>) {
        if self
            .registrations
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < Self::CLOSED).then_some(n + 1)
            })
            .is_err()
        {
            return;
        }
        let mut waiters = self.waiters.lock().unwrap();
        waiters.retain(|w| w.strong_count() != 0);
        waiters.push(Arc::downgrade(observer));
        drop(waiters);
        if self.registrations.fetch_sub(1, Ordering::AcqRel) == Self::CLOSED + 1 {
            self.notify();
        }
    }

    fn release(&self) {
        if self.registrations.fetch_or(Self::CLOSED, Ordering::AcqRel) == 0 {
            self.notify();
        }
    }

    fn notify(&self) {
        let waiters = std::mem::take(&mut *self.waiters.try_lock().expect("registration closed"));
        for observer in waiters.into_iter().filter_map(|w| w.upgrade()) {
            observer.wake();
        }
    }
}

struct Released {
    at: Arc<OnceLock<Instant>>,
    observer: Arc<AtomicWaker>,
}

impl Future for Released {
    type Output = Instant;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Instant> {
        self.observer.register(cx.waker());
        match self.at.get() {
            Some(&at) => {
                self.observer.take();
                Poll::Ready(at)
            }
            None => Poll::Pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;
    use std::sync::Barrier;
    use std::sync::atomic::AtomicBool;
    use std::task::{Wake, Waker};

    #[derive(Default)]
    struct Signal(AtomicBool);

    impl Wake for Signal {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::Release);
        }
    }

    #[test]
    fn release_wakes_progress_and_replacement_observer_without_retaining_owner() {
        let life = Arc::new(Lifecycle::default());
        let weak = Arc::downgrade(&life);
        let progress = Arc::new(Signal::default());
        life.progress.register(&Waker::from(progress.clone()));
        assert!(life.released().now_or_never().is_none());

        let mut released = life.released();
        let mut second = life.released();
        let observer = Arc::new(Signal::default());
        let waker = Waker::from(observer.clone());
        assert!(
            Pin::new(&mut released)
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        let other = Arc::new(Signal::default());
        let second_waker = Waker::from(other.clone());
        assert!(
            Pin::new(&mut second)
                .poll(&mut Context::from_waker(&second_waker))
                .is_pending()
        );
        let before = Instant::now();
        let late = std::thread::spawn(move || {
            life.release();
            assert!(life.finish());
            life.released()
        })
        .join()
        .unwrap();
        assert!(weak.upgrade().is_none());
        assert!(progress.0.load(Ordering::Acquire));
        assert!(observer.0.load(Ordering::Acquire));
        assert!(other.0.load(Ordering::Acquire));
        let at = late.now_or_never().unwrap();
        assert!(at >= before);
        assert_eq!(released.now_or_never(), Some(at));
        assert_eq!(second.now_or_never(), Some(at));
    }

    #[test]
    fn release_does_not_wait_for_observer_registration() {
        let life = Lifecycle::default();
        let mut first = life.released();
        let signal = Arc::new(Signal::default());
        let waker = Waker::from(signal.clone());
        assert!(
            Pin::new(&mut first)
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        std::thread::scope(|scope| {
            let guard = life.observers.waiters.lock().unwrap();
            let registering = scope.spawn(|| life.released());
            while life.observers.registrations.load(Ordering::Acquire) == 0 {
                std::thread::yield_now();
            }
            life.release();
            assert!(life.is_released());
            drop(guard);
            let second = registering.join().unwrap();
            assert!(signal.0.load(Ordering::Acquire));
            assert_eq!(first.now_or_never(), second.now_or_never());
        });
    }

    #[test]
    fn abort_and_retirement_have_one_winner_after_release() {
        let life = Lifecycle::default();
        life.release();
        let start = Barrier::new(2);
        std::thread::scope(|scope| {
            let abort = scope.spawn(|| {
                start.wait();
                life.abort()
            });
            start.wait();
            let finished = life.finish();
            let aborted = abort.join().unwrap();
            assert_ne!(finished, aborted);
            assert_eq!(life.aborted(), aborted);
        });
    }

    #[test]
    fn panic_release_prevents_success_but_cannot_undo_retirement() {
        struct Owner<'a>(&'a Lifecycle);
        impl Drop for Owner<'_> {
            fn drop(&mut self) {
                self.0.release();
            }
        }
        for retired in [false, true] {
            let life = Lifecycle::default();
            if retired {
                assert!(life.finish());
            }
            std::thread::scope(|scope| {
                let handler = scope.spawn(|| {
                    let _owner = Owner(&life);
                    panic!("handler failed");
                });
                assert!(handler.join().is_err());
            });
            assert!(life.released().now_or_never().is_some());
            assert_eq!(life.aborted(), !retired);
            assert!(!life.finish());
            assert!(!life.abort());
        }
    }
}
