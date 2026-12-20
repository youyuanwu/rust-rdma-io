use super::*;
#[test_log::test]
fn safe_v3_registered_buffers() {
    let pd = require_v3_device!().alloc_pd().unwrap();
    let mut bytes = Vec::with_capacity(4096);
    bytes.extend_from_slice(b"hello");
    let address = bytes.as_ptr();
    let direct = RegisteredBuf::register(&pd, bytes).unwrap();
    assert_eq!(direct.as_slice().as_ptr(), address);
    assert_eq!(direct.as_slice(), b"hello");
    assert_eq!(direct.capacity(), 5);
    drop(direct);

    let pool = RegisteredBufPool::new(
        &pd,
        PoolConfig {
            buffer_size: 64,
            buffer_count: 2,
        },
    )
    .unwrap();
    let weak_pd = Arc::downgrade(&pd);
    let mut first = pool.try_acquire().unwrap();
    let mut second = pool.try_acquire().unwrap();
    assert_eq!(pool.available(), 0);
    drop(pd);
    drop(pool);
    assert!(weak_pd.upgrade().is_some());
    let writer = std::thread::spawn(move || {
        second.as_mut_slice().fill(2);
        second.slice(..)
    });
    first.as_mut_slice().fill(1);
    let second = writer.join().unwrap();
    assert_eq!(second.as_slice(), &[2; 64]);
    drop(second);
    assert_eq!(first.slice(..).as_slice(), &[1; 64]);
    assert!(weak_pd.upgrade().is_none());
}

#[test_log::test]
fn safe_v3_view_holds_slot_and_preserves_parent_length() {
    let pd = require_v3_device!().alloc_pd().unwrap();
    let pool = RegisteredBufPool::new(
        &pd,
        PoolConfig {
            buffer_size: 8,
            buffer_count: 1,
        },
    )
    .unwrap();
    let mut buf = pool.try_acquire().unwrap();
    buf.as_mut_slice().copy_from_slice(b"abcdefgh");
    buf.set_len(6).unwrap();
    let mut view = buf.slice(2..=5);
    assert_eq!(view.as_slice(), b"cdef");
    view.as_mut_slice().copy_from_slice(b"1234");
    view.set_len(2).unwrap();
    assert!(view.set_len(5).is_err());
    assert_eq!(view.as_slice(), b"12");
    assert!(matches!(
        pool.try_acquire(),
        Err(rdma_io::Error::WouldBlock)
    ));
    let buf = view.into_inner();
    assert_eq!(buf.as_slice(), b"ab1234");
    drop(buf);
    let next = pool.try_acquire().unwrap();
    assert!(next.is_empty());
    assert_eq!(next.capacity(), 8);
}
