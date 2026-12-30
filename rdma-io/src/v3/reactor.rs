//! Runtime integration for nonblocking RDMA event sources.

use std::io;
use std::os::fd::BorrowedFd;
use std::task::{Context, Poll};
use std::time::Duration;

use crate::Result;

#[cfg(feature = "tokio")]
use tokio::io::unix::AsyncFd;

/// Register event sources with the application's runtime. This does not
/// start a task or take ownership of the original descriptor.
pub trait Reactor: Send + Sync {
    /// Runtime registration used to wait for file descriptor readiness.
    type Notifier: FdNotifier;

    /// Register a nonblocking descriptor. The notifier must own any duplicate
    /// it needs and deregister it on drop.
    fn register(&self, fd: BorrowedFd<'_>) -> io::Result<Self::Notifier>;

    /// Wake the progress task at a disconnect or forced-drain deadline,
    /// even if no CQ generates another event. Drop cancels the timer.
    fn sleep(&self, duration: Duration) -> impl Future<Output = ()> + Send + 'static;
}

/// Read readiness for one event source, polled by a single progress task.
pub trait FdNotifier: Send {
    /// Try one nonblocking event read when readable. Keep readiness after
    /// success: the same edge may cover multiple queued events.
    ///
    /// `read` must read the registered source and report `Error::WouldBlock`
    /// or a would-block `Error::Verbs` only when the source is drained.
    /// Clear only the observed readiness in that case, then check again or
    /// register the current waker before returning `Pending`. Propagate all
    /// other errors. A stale notification may cause `read` to be retried.
    fn poll_read<T>(
        &mut self,
        cx: &mut Context<'_>,
        read: impl FnMut() -> Result<T>,
    ) -> Poll<Result<T>>;
}

/// Tokio readiness adapter. Register sources inside an I/O-enabled runtime.
#[cfg(feature = "tokio")]
#[derive(Clone, Copy, Debug, Default)]
pub struct TokioReactor;

#[cfg(feature = "tokio")]
impl Reactor for TokioReactor {
    type Notifier = TokioFdNotifier;

    fn register(&self, fd: BorrowedFd<'_>) -> io::Result<Self::Notifier> {
        let fd = fd.try_clone_to_owned()?;
        // SAFETY: AsyncFd owns the duplicate and never replaces or closes it early.
        Ok(TokioFdNotifier(unsafe { AsyncFd::register(fd)? }))
    }

    fn sleep(&self, duration: Duration) -> impl Future<Output = ()> + Send + 'static {
        tokio::time::sleep(duration)
    }
}

/// Tokio readiness registration for a nonblocking RDMA event source.
#[cfg(feature = "tokio")]
pub struct TokioFdNotifier(AsyncFd<std::os::fd::OwnedFd>);

#[cfg(feature = "tokio")]
impl FdNotifier for TokioFdNotifier {
    fn poll_read<T>(
        &mut self,
        cx: &mut Context<'_>,
        mut read: impl FnMut() -> Result<T>,
    ) -> Poll<Result<T>> {
        loop {
            let mut guard = std::task::ready!(self.0.poll_read_ready(cx))?;
            match read() {
                Err(crate::Error::WouldBlock) => {}
                Err(crate::Error::Verbs(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
                result => return Poll::Ready(result),
            }
            if guard.ready().is_read_closed() {
                return Poll::Ready(Err(crate::Error::ConnectionFault(
                    "event descriptor closed",
                )));
            }
            guard.clear_ready();
        }
    }
}

#[cfg(all(test, feature = "tokio"))]
mod tests {
    use super::*;
    use crate::Error;
    use std::future::poll_fn;
    use std::io::{Read, Write};
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;
    use tokio::time::timeout;

    fn read_byte(mut reader: &UnixStream) -> Result<u8> {
        let mut byte = [0];
        reader.read_exact(&mut byte)?;
        Ok(byte[0])
    }

    #[tokio::test]
    async fn notifier_keeps_descriptor_alive_after_original_is_dropped() {
        let (reader, mut writer) = UnixStream::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        let mut notifier = TokioReactor.register(reader.as_fd()).unwrap();
        drop(reader);
        writer.write_all(b"ready").unwrap();
        let ready = poll_fn(|cx| notifier.poll_read(cx, || Ok(())));
        timeout(Duration::from_secs(1), ready)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn one_edge_delivers_multiple_events_and_rearms_after_would_block() {
        let (reader, mut writer) = UnixStream::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        let mut notifier = TokioReactor.register(reader.as_fd()).unwrap();
        writer.write_all(b"ab").unwrap();
        for expected in b"ab" {
            let read = poll_fn(|cx| notifier.poll_read(cx, || read_byte(&reader)));
            assert_eq!(
                timeout(Duration::from_secs(1), read)
                    .await
                    .unwrap()
                    .unwrap(),
                *expected
            );
        }

        // The previous edge is still cached. Prove that polling the empty
        // source clears it and parks before the next byte is written.
        let mut parked = false;
        let read = poll_fn(|cx| {
            let result = notifier.poll_read(cx, || read_byte(&reader));
            if !parked {
                assert!(result.is_pending());
                parked = true;
                writer.write_all(b"c").unwrap();
            }
            result
        });
        assert_eq!(
            timeout(Duration::from_secs(1), read)
                .await
                .unwrap()
                .unwrap(),
            b'c'
        );
    }

    #[tokio::test]
    async fn stale_cm_readiness_retries_and_preserves_other_errors() {
        let (reader, mut writer) = UnixStream::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        let mut notifier = TokioReactor.register(reader.as_fd()).unwrap();
        writer.write_all(b"a").unwrap();
        let mut stale = false;
        let read = poll_fn(|cx| {
            notifier.poll_read(cx, || {
                if !stale {
                    assert_eq!(read_byte(&reader)?, b'a');
                    assert!(matches!(read_byte(&reader), Err(Error::Verbs(e)) if e.kind() == io::ErrorKind::WouldBlock));
                    stale = true;
                    writer.write_all(b"b").unwrap();
                    return Err(Error::WouldBlock);
                }
                Err::<(), _>(Error::ConnectionFault("event read failed"))
            })
        });
        assert!(matches!(
            timeout(Duration::from_secs(1), read).await.unwrap(),
            Err(Error::ConnectionFault("event read failed"))
        ));
        drop(notifier);
        assert_eq!(read_byte(&reader).unwrap(), b'b');
    }
}
