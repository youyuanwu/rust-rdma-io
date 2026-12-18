//! Intercept synchronous release of one real MR on the current test thread.

use super::OwnedMemoryRegion;
use rdma_io_sys::{ibv_dereg_mr, ibv_mr};
use std::cell::Cell;

thread_local! {
    static TARGET: Cell<*mut ibv_mr> = const { Cell::new(std::ptr::null_mut()) };
    static ATTEMPTS: Cell<usize> = const { Cell::new(0) };
    static RETAINED: Cell<Option<OwnedMemoryRegion>> = const { Cell::new(None) };
}

pub(crate) fn fail_release(mr: *mut ibv_mr, run: impl FnOnce()) -> (usize, OwnedMemoryRegion) {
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
    (ATTEMPTS.get(), RETAINED.take().expect("MR not quarantined"))
}

pub(super) unsafe fn deregister_owned(mr: *mut ibv_mr) -> i32 {
    if TARGET.get() == mr {
        ATTEMPTS.set(ATTEMPTS.get() + 1);
        return libc::EBUSY;
    }
    unsafe { ibv_dereg_mr(mr) }
}

pub(super) fn quarantine(mr: OwnedMemoryRegion) {
    if TARGET.get() == mr.as_raw() {
        RETAINED.set(Some(mr));
    } else {
        std::mem::forget(mr);
    }
}
