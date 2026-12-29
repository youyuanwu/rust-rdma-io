use super::*;
use crate::v3::cm::VerbsQp;
use crate::v3::completion::CompletionDriver;
use crate::v3::registry::Limits;
use crate::v3::stream::ring::ReceiveRing;
use crate::v3::{RdmaBufMut, RegisteredBuf, op};
use futures::FutureExt;
use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};

#[test]
fn checked_ranges_preserve_destination_on_failure() {
    let src: Vec<u8> = (0..33).collect();
    // SAFETY: the source is initialized, immutable and separate from each destination.
    let copy =
        |offset, dst: &mut [u8]| unsafe { copy_from_io(src.as_ptr(), src.len(), offset, dst) };
    for (offset, len) in [(0, 33), (1, 32), (16, 17), (32, 1), (33, 0)] {
        let mut dst = vec![1; len + 2];
        copy(offset, &mut dst[1..=len]).unwrap();
        assert_eq!(dst[0], 1);
        assert_eq!(dst[len + 1], 1);
        assert_eq!(dst[1..=len], src[offset..offset + len]);
    }
    for (offset, len) in [(34, 0), (33, 1), (2, 32), (usize::MAX, 2)] {
        let mut dst = [1; 32];
        assert!(copy(offset, &mut dst[..len]).is_err());
        assert_eq!(dst, [1; 32]);
    }
}

#[test_log::test]
fn cancelled_setup_releases_unpublished_registration() {
    let ctx = require_rdma_device!();
    let pd = ctx.alloc_pd().unwrap();
    let weak = Arc::downgrade(&pd);
    let setup = async move {
        let memory = SharedRegisteredMemory::register(&pd, 4096).unwrap();
        drop(pd);
        std::future::pending::<()>().await;
        memory
    };
    assert!(setup.now_or_never().is_none());
    assert!(weak.upgrade().is_none());
}

#[test_log::test]
fn close_waits_for_copy_and_rejects_later_reads() {
    let ctx = require_rdma_device!();
    let pd = ctx.alloc_pd().unwrap();
    let weak = Arc::downgrade(&pd);
    let memory = SharedRegisteredMemory::register(&pd, 32).unwrap();
    drop(pd);
    let mut dst = [1; 32];
    std::thread::scope(|scope| {
        let hold = memory.acquire().unwrap();
        let close = scope.spawn(|| memory.close());
        while !memory.closing.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        assert!(!close.is_finished());
        assert!(weak.upgrade().is_some());
        assert!(memory.read_into(0, &mut dst).is_err());
        assert_eq!(dst, [1; 32]);
        let bytes = hold.as_ref().unwrap().buffer();
        // SAFETY: the guard still owns this unpublished MR despite close.
        unsafe { copy_from_io(bytes.as_ptr(), bytes.len(), 0, &mut dst) }.unwrap();
        drop(hold);
        close.join().unwrap().unwrap();
    });
    assert_eq!(dst, [0; 32]);
    assert!(weak.upgrade().is_none());
    assert!(memory.close().is_err());
    dst.fill(1);
    assert!(memory.read_into(0, &mut dst).is_err());
    assert_eq!(dst, [1; 32]);
}

#[test_log::test]
fn failed_close_retains_the_heap_and_pd_without_retry() {
    let ctx = require_rdma_device!();
    let pd = ctx.alloc_pd().unwrap();
    let weak = Arc::downgrade(&pd);
    let memory = SharedRegisteredMemory::register(&pd, 33).unwrap();
    let descriptor = memory.descriptor(&pd).unwrap();
    let raw = memory.acquire().unwrap().as_ref().unwrap().as_raw();
    drop(pd);
    let (attempts, mr) = crate::mr::release_test::fail_release(raw, || {
        assert!(matches!(memory.close(), Err(Error::Verbs(_))));
        assert!(memory.read_into(0, &mut [0; 1]).is_err());
        drop(memory);
    });
    assert_eq!(attempts, 1);
    assert_eq!(mr.buffer().as_ptr() as u64, descriptor.addr());
    assert_eq!(mr.buffer().len(), descriptor.capacity());
    assert!(weak.upgrade().is_some());
    drop(mr);
    assert!(weak.upgrade().is_none());
}

#[test_log::test]
fn live_rxe_ring_copy_and_concurrent_overwrites() {
    const LEN: usize = 65535;
    let ctx = require_rdma_device!(rxe);
    let pd = ctx.alloc_pd().unwrap();
    // This fixture alone holds the key. Retain the MR on panic rather than
    // tearing it down with an unaccounted loopback WRITE.
    let memory = ManuallyDrop::new(SharedRegisteredMemory::register(&pd, LEN + 1).unwrap());
    let target = memory.descriptor(&pd).unwrap();
    let send = ctx.create_cq(16).unwrap();
    let recv = ctx.create_cq(16).unwrap();
    let qp = pd.create_qp(&send, &recv, &Default::default()).unwrap();
    qp.to_init(1, 0, AccessFlags::REMOTE_WRITE.bits()).unwrap();
    let number = qp.qp_num();
    qp.to_rtr(number, 0, &ctx.query_gid(1, 0).unwrap(), 1)
        .unwrap();
    qp.to_rts(0).unwrap();
    let mut driver = CompletionDriver::new(send, recv).unwrap();
    let limits = Limits {
        depth: 1,
        operations: 2,
    };
    let submitter = driver.attach(VerbsQp::Raw(qp), limits, limits).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut complete = |count| {
        let mut reaped = 0;
        while reaped < count {
            reaped += driver.sweep().unwrap();
            assert!(Instant::now() < deadline, "loopback WRITE timed out");
            std::thread::yield_now();
        }
    };
    let slot = RegisteredBuf::register(&pd, vec![0]).unwrap();
    let notification = submitter.try_post(op::Recv::new(slot)).unwrap();
    let src = RegisteredBuf::register(&pd, (0..LEN).map(|n| n as u8).collect()).unwrap();
    let write = submitter
        .try_post(op::Write::with_imm(src, target, 0, 0))
        .unwrap();
    complete(2);
    let (result, mut src) = write.now_or_never().unwrap();
    result.unwrap();
    let mut ring = ReceiveRing::read(LEN + 1).unwrap();
    ring.on_write(notification.now_or_never().unwrap().0.unwrap())
        .unwrap();
    let mut delivered = vec![0; LEN];
    let copy = |offset, dst: &mut [u8]| memory.read_into(offset, dst);
    assert_eq!(ring.read_into(&mut delivered[..7], copy).unwrap(), 7);
    assert_eq!(ring.read_into(&mut delivered[7..], copy).unwrap(), LEN - 7);

    // Deliberately overwrite the same range without waiting for the head.
    // A racing copy need not be a snapshot; verify the final stable write.
    let observed = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            for byte in 1..=32 {
                src.as_mut_slice().fill(byte);
                let write = submitter.try_post(op::Write::new(src, target, 0)).unwrap();
                complete(1);
                let (result, returned) = write.now_or_never().unwrap();
                result.unwrap();
                src = returned;
                if byte == 1 {
                    while !observed.load(Ordering::Acquire) {
                        assert!(Instant::now() < deadline, "first overwrite not observed");
                        std::thread::yield_now();
                    }
                }
            }
        });
        let mut dst = vec![0; LEN + 2];
        while !writer.is_finished() {
            memory.read_into(0, &mut dst[1..=LEN]).unwrap();
            if dst[1] == 1 {
                observed.store(true, Ordering::Release);
            }
            std::thread::yield_now();
        }
        writer.join().unwrap();
        memory.read_into(0, &mut dst[1..=LEN]).unwrap();
        assert_eq!(dst[0], 0);
        assert_eq!(dst[LEN + 1], 0);
        assert!(dst[1..=LEN].iter().all(|&byte| byte == 32));
    });
    driver.retire(number).unwrap();
    drop(submitter);
    ManuallyDrop::into_inner(memory).close().unwrap();
    assert!(delivered.iter().enumerate().all(|(i, &b)| b == i as u8));
}
