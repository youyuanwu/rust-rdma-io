//! Intercept synchronous release of one real MR on the current test thread.

use super::{OwnedMemoryRegion, Registration};
use rdma_io_sys::{ibv_dereg_mr, ibv_mr};
use std::any::Any;
use std::cell::Cell;

thread_local! {
    static TARGET: Cell<*mut ibv_mr> = const { Cell::new(std::ptr::null_mut()) };
    static ATTEMPTS: Cell<usize> = const { Cell::new(0) };
    static RETAINED: Cell<Option<Box<dyn Any>>> = const { Cell::new(None) };
}

pub(crate) fn fail_release(mr: *mut ibv_mr, run: impl FnOnce()) -> (usize, OwnedMemoryRegion) {
    let (attempts, retained) = fail_registration(mr, run);
    (attempts, OwnedMemoryRegion(retained))
}

pub(crate) fn fail_registration<T>(
    mr: *mut ibv_mr,
    run: impl FnOnce(),
) -> (usize, Registration<T>) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TARGET.set(std::ptr::null_mut());
            ATTEMPTS.set(0);
            drop(RETAINED.take());
        }
    }

    assert!(!mr.is_null() && TARGET.get().is_null());
    let _reset = Reset;
    TARGET.set(mr);
    run();
    let retained = RETAINED.take().expect("MR not quarantined");
    (
        ATTEMPTS.get(),
        *retained.downcast().expect("wrong MR storage type"),
    )
}

pub(super) unsafe fn deregister_owned(mr: *mut ibv_mr) -> i32 {
    if TARGET.get() == mr {
        ATTEMPTS.set(ATTEMPTS.get() + 1);
        return libc::EBUSY;
    }
    unsafe { ibv_dereg_mr(mr) }
}

pub(super) fn quarantine<T>(mr: Registration<T>) {
    if TARGET.get() == mr.as_raw() {
        RETAINED.set(Some(Box::new(mr)));
    } else {
        std::mem::forget(mr);
    }
}
