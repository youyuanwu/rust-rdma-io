use super::{RSocketListener, RSocketStream, Socket, check, sys};
use socket2::SockAddr;
use std::collections::HashMap;
use std::fs::File;
use std::future::poll_fn;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr};
use std::os::fd::{AsRawFd, FromRawFd};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker, ready};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::runtime::Handle;
use tokio::sync::Notify;

/// How a shared rsocket driver waits for readiness.
#[derive(Clone, Copy, Debug, Default)]
pub enum RSocketDriverMode {
    /// Batch stream waits over one Tokio yield before signaling the blocking-pool thread.
    #[default]
    Blocking,
    /// Poll cooperatively on the runtime worker. Can occupy a full CPU.
    BusyPoll,
}

/// Explicitly spawn [`Self::run`] and await it after [`RSocketHandle::shutdown`].
///
/// The default mode uses one blocking-pool thread for the driver's lifetime.
/// Leave room in the pool for listener setup and socket teardown.
///
/// ```no_run
/// use rdma_io_rsocket::RSocketDriver;
/// use tokio::io::AsyncWriteExt;
///
/// # async fn example(addr: std::net::SocketAddr) -> std::io::Result<()> {
/// let (handle, driver) = RSocketDriver::new()?;
/// let progress = tokio::spawn(driver.run());
/// let result = async {
///     let mut stream = handle.connect(addr).await?;
///     stream.write_all(b"hello").await?;
///     stream.shutdown().await
/// }.await;
/// handle.shutdown();
/// progress.await??;
/// result
/// # }
/// ```
pub struct RSocketDriver(Arc<Shared>);

/// Creates streams and listeners sharing a single polling loop.
#[derive(Clone)]
pub struct RSocketHandle(Arc<Shared>);

struct Shared {
    control: Option<File>,
    signalled: AtomicBool,
    io_pending: AtomicBool,
    changed: Notify,
    stopped: AtomicBool,
    sources: Mutex<HashMap<i32, Arc<Source>>>,
}

enum Endpoint {
    Listener(RSocketListener),
    Stream(RSocketStream),
}

// Each poll snapshot pins the native endpoint, even after deregistration.
// A new socket cannot reuse this handle until the last snapshot releases it.
struct Source {
    fd: i32,
    runtime: Handle,
    state: Mutex<State>,
}

struct State {
    // Absent only while a blocking half-close owns the stream.
    endpoint: Option<Endpoint>,
    polling: bool,
    retry: bool,
    events: i16,
    waiters: [Option<Waker>; 2],
    scans: usize,
}

const READ: usize = 0;
const WRITE: usize = 1;
const SCAN_BUDGET: usize = 256;

impl State {
    fn interest(&self) -> i16 {
        let mut events = 0;
        if self.waiters[READ].is_some() {
            events |= libc::POLLIN;
        }
        if self.waiters[WRITE].is_some() {
            events |= libc::POLLOUT;
        }
        events
    }

    fn stream(&mut self) -> &mut RSocketStream {
        let Some(Endpoint::Stream(stream)) = &mut self.endpoint else {
            unreachable!("stream operation without a connected stream")
        };
        stream
    }

    fn stream_for_io(&mut self) -> io::Result<&mut RSocketStream> {
        let events = std::mem::take(&mut self.events);
        let stream = self.stream();
        if events & (libc::POLLERR | libc::POLLNVAL) != 0 && stream.terminal_error.is_none() {
            // SO_ERROR is destructive. Retain it for both directions, but let
            // reads drain bytes already delivered before the failed completion.
            let code = stream.socket.take_error()?;
            stream.terminal_error = Some(if code == 0 { libc::EIO } else { code });
        }
        Ok(stream)
    }

    fn take_waiters(&mut self) -> [Option<Waker>; 2] {
        self.retry = false;
        self.scans = 0;
        std::mem::take(&mut self.waiters)
    }
}

fn wake(waiters: [Option<Waker>; 2]) {
    for waiter in waiters.into_iter().flatten() {
        waiter.wake();
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        if let Some(endpoint) = self.state.get_mut().unwrap().endpoint.take() {
            // rclose can wait for completions even with O_NONBLOCK.
            self.runtime.spawn_blocking(move || drop(endpoint));
        }
    }
}

impl Shared {
    fn ensure_running(&self) -> io::Result<()> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "rsocket driver stopped",
            ));
        }
        Ok(())
    }

    fn signal_io(&self) {
        // Keep the batch open through the yield, even after Notify consumes its permit.
        if self.control.is_none() || !self.io_pending.swap(true, Ordering::AcqRel) {
            self.changed.notify_one();
        }
    }

    async fn flush_io_batch(&self) {
        self.changed.notified().await;
        tokio::task::yield_now().await;
        // Reopen admission before signaling so a racing waiter can start the next batch.
        self.io_pending.swap(false, Ordering::AcqRel);
        self.signal();
    }

    fn signal(&self) {
        if let Some(mut fd) = self.control.as_ref() {
            // Multiple sockets can register before the polling thread runs.
            // One event is enough to make it rebuild the entire snapshot.
            if self.signalled.swap(true, Ordering::AcqRel) {
                return;
            }
            // A full eventfd already has a wakeup pending.
            if let Err(error) = fd.write_all(&1u64.to_ne_bytes())
                && error.kind() != io::ErrorKind::WouldBlock
            {
                panic!("rsocket eventfd write failed: {error}");
            }
        } else {
            self.changed.notify_one();
        }
    }

    fn stop(&self) {
        if !self.stopped.swap(true, Ordering::AcqRel) {
            self.signal();
            let sources = std::mem::take(&mut *self.sources.lock().unwrap());
            for source in sources.into_values() {
                let waiters = source.state.lock().unwrap().take_waiters();
                wake(waiters);
            }
        }
    }
}

impl RSocketDriver {
    /// Create a driver with the default blocking wait strategy.
    pub fn new() -> io::Result<(RSocketHandle, Self)> {
        Self::with_mode(RSocketDriverMode::default())
    }

    /// Create a driver and handle using the selected readiness strategy.
    pub fn with_mode(mode: RSocketDriverMode) -> io::Result<(RSocketHandle, Self)> {
        let control = match mode {
            RSocketDriverMode::Blocking => {
                let fd =
                    check(unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) })?;
                // SAFETY: eventfd returned a new kernel descriptor owned by this driver.
                Some(unsafe { File::from_raw_fd(fd) })
            }
            RSocketDriverMode::BusyPoll => None,
        };
        let shared = Arc::new(Shared {
            control,
            signalled: AtomicBool::new(false),
            io_pending: AtomicBool::new(false),
            changed: Notify::new(),
            stopped: AtomicBool::new(false),
            sources: Mutex::new(HashMap::new()),
        });
        Ok((RSocketHandle(shared.clone()), Self(shared)))
    }

    /// Drive all registered sockets until shutdown or a native polling error.
    pub async fn run(self) -> io::Result<()> {
        let shared = &self.0;
        if shared.control.is_some() {
            let driver = shared.clone();
            let mut poller = tokio::task::spawn_blocking(move || {
                let mut batch = Batch::default();
                while !driver.stopped.load(Ordering::Acquire) {
                    batch.poll(&driver)?;
                }
                Ok(())
            });
            loop {
                tokio::select! {
                    biased;
                    result = &mut poller => return result.map_err(io::Error::other)?,
                    () = shared.flush_io_batch() => {}
                }
            }
        }

        let mut batch = Batch::default();
        while !shared.stopped.load(Ordering::Acquire) {
            if batch.poll(shared)? {
                tokio::task::yield_now().await;
            } else {
                shared.changed.notified().await;
            }
        }
        Ok(())
    }
}

impl Drop for RSocketDriver {
    fn drop(&mut self) {
        // Aborting an async task does not cancel its spawn_blocking closure.
        self.0.stop();
    }
}

#[derive(Default)]
struct Batch {
    sources: Vec<Arc<Source>>,
    fds: Vec<libc::pollfd>,
}

impl Batch {
    fn poll(&mut self, shared: &Shared) -> io::Result<bool> {
        self.fds.clear();
        for source in shared.sources.lock().unwrap().values() {
            let mut state = source.state.lock().unwrap();
            let events = state.interest();
            if events == 0 || state.endpoint.is_none() {
                continue;
            }
            state.polling = true;
            self.sources.push(source.clone());
            self.fds.push(libc::pollfd {
                fd: source.fd,
                events,
                revents: 0,
            });
        }
        if let Some(control) = &shared.control {
            self.fds.push(libc::pollfd {
                fd: control.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
        } else if self.fds.is_empty() {
            return Ok(false);
        }

        let timeout = if shared.control.is_some() { -1 } else { 0 };
        // SAFETY: The snapshot holds every socket alive and polling excludes
        // application I/O. The control fd lives as long as Shared.
        let result =
            check(unsafe { sys::rpoll(self.fds.as_mut_ptr(), self.fds.len() as _, timeout) });
        if result.is_ok()
            && let Some(mut control) = shared.control.as_ref()
        {
            let flags = self.fds.last().unwrap().revents;
            if flags & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                return Err(io::Error::other("rsocket control fd failed"));
            }
            if flags & libc::POLLIN != 0 {
                control.read_exact(&mut [0; size_of::<u64>()])?;
                // Consume all changes published before this point. Anything
                // arriving after this exchange writes another wakeup.
                shared.signalled.swap(false, Ordering::AcqRel);
            }
        }
        for (source, poll) in self.sources.drain(..).zip(&self.fds) {
            let mut state = source.state.lock().unwrap();
            state.polling = false;
            if result.is_ok() {
                state.events |= poll.revents;
            }
            state.scans += 1;
            if state.retry || state.events != 0 || (timeout == 0 && state.scans >= SCAN_BUDGET) {
                let waiters = state.take_waiters();
                drop(state);
                wake(waiters);
            }
        }
        match result {
            Err(error) if error.kind() != io::ErrorKind::Interrupted => Err(error),
            _ => Ok(true),
        }
    }
}

#[test]
fn blocking_control_coalesces_a_burst_and_rearms_after_drain() {
    let (handle, _driver) = RSocketDriver::new().unwrap();
    let shared = &handle.0;
    let mut control = shared.control.as_ref().unwrap();
    shared.signal();
    Batch::default().poll(shared).unwrap();

    shared.signal();
    shared.signal();
    let mut count = [0; size_of::<u64>()];
    control.read_exact(&mut count).unwrap();
    assert_eq!(u64::from_ne_bytes(count), 1);
}

#[tokio::test]
async fn stream_waiters_share_one_yield_and_one_control_signal() {
    let (handle, _driver) = RSocketDriver::new().unwrap();
    let shared = &handle.0;
    let mut control = shared.control.as_ref().unwrap();
    let mut cx = Context::from_waker(Waker::noop());
    let mut count = [0; size_of::<u64>()];

    shared.signal_io();
    let mut batch = std::pin::pin!(shared.flush_io_batch());
    assert!(batch.as_mut().poll(&mut cx).is_pending());
    shared.signal_io();
    assert_eq!(
        control.read(&mut count).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert!(batch.as_mut().poll(&mut cx).is_ready());
    control.read_exact(&mut count).unwrap();
    assert_eq!(u64::from_ne_bytes(count), 1);

    // The second registration joined the batch instead of queuing another one.
    let mut next = std::pin::pin!(shared.changed.notified());
    assert!(next.as_mut().poll(&mut cx).is_pending());
    shared.signal_io();
    assert!(next.as_mut().poll(&mut cx).is_ready());
}

#[test]
fn shutdown_bypasses_pending_stream_batch() {
    let (handle, _driver) = RSocketDriver::new().unwrap();
    let mut control = handle.0.control.as_ref().unwrap();
    handle.0.signal_io();
    handle.shutdown();
    let mut count = [0; size_of::<u64>()];
    control.read_exact(&mut count).unwrap();
    assert_eq!(u64::from_ne_bytes(count), 1);
}

struct Registration {
    shared: Arc<Shared>,
    source: Arc<Source>,
}

impl Registration {
    fn new(shared: &Arc<Shared>, endpoint: Endpoint) -> io::Result<Self> {
        let fd = match &endpoint {
            Endpoint::Stream(s) => s.socket.0,
            Endpoint::Listener(l) => l.socket.0,
        };
        let source = Arc::new(Source {
            fd,
            runtime: Handle::current(),
            state: Mutex::new(State {
                endpoint: Some(endpoint),
                polling: false,
                retry: false,
                events: 0,
                waiters: [None, None],
                scans: 0,
            }),
        });
        let mut sources = shared.sources.lock().unwrap();
        shared.ensure_running()?;
        sources.insert(fd, source.clone());
        Ok(Self {
            shared: shared.clone(),
            source,
        })
    }

    fn poll<T>(
        &self,
        cx: &Context<'_>,
        dir: usize,
        on_block: fn(&Shared),
        op: impl FnOnce(&mut State) -> io::Result<T>,
    ) -> Poll<io::Result<T>> {
        let mut state = self.source.state.lock().unwrap();
        self.shared.ensure_running()?;
        if state.polling || state.endpoint.is_none() {
            state.waiters[dir] = Some(cx.waker().clone());
            if state.polling {
                // Interrupt the snapshot before letting another direction use the socket.
                state.retry = true;
                self.shared.signal();
            }
            return Poll::Pending;
        }
        state.waiters[dir] = None;
        let result = op(&mut state);
        if let Err(e) = &result
            && e.kind() == io::ErrorKind::WouldBlock
        {
            // Registration and the attempt above are serialized with snapshot
            // creation. rpoll checks actual readiness before sleeping.
            state.waiters[dir] = Some(cx.waker().clone());
            on_block(&self.shared);
            return Poll::Pending;
        }
        Poll::Ready(result)
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.shared.sources.lock().unwrap().remove(&self.source.fd);
        self.shared.signal();
    }
}

impl RSocketHandle {
    /// Stop the driver and fail outstanding waits. This is idempotent.
    pub fn shutdown(&self) {
        self.0.stop();
    }

    /// Bind a nonblocking listener. Native listener setup starts a CM service.
    pub async fn bind(&self, addr: SocketAddr) -> io::Result<AsyncRSocketListener> {
        self.0.ensure_running()?;
        let shared = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let mut listener = RSocketListener::bind(addr)?;
            listener.set_nonblocking(true)?;
            let local = listener.local_addr()?;
            let registration = Registration::new(&shared, Endpoint::Listener(listener))?;
            Ok(AsyncRSocketListener {
                registration,
                local,
            })
        })
        .await
        .map_err(io::Error::other)?
    }

    /// Establish an rsocket connection, driving EINPROGRESS through rpoll.
    pub async fn connect(&self, addr: SocketAddr) -> io::Result<AsyncRSocketStream> {
        self.0.ensure_running()?;
        let address = SockAddr::from(addr);
        let socket = Socket::new(&address)?;
        socket.set_nonblocking(true)?;
        let registration =
            Registration::new(&self.0, Endpoint::Stream(RSocketStream::new(socket)))?;
        let result = check(unsafe {
            sys::rconnect(
                registration.source.fd,
                address.as_ptr().cast(),
                address.len(),
            )
        });
        if let Err(error) = result {
            if error.raw_os_error() != Some(libc::EINPROGRESS) {
                return Err(error);
            }
            poll_fn(|cx| {
                registration.poll(cx, WRITE, Shared::signal, |state| {
                    let events = std::mem::take(&mut state.events);
                    if events == 0 {
                        return Err(io::ErrorKind::WouldBlock.into());
                    }
                    state.stream().check_error()?;
                    if events & (libc::POLLERR | libc::POLLNVAL | libc::POLLHUP) != 0 {
                        return Err(io::ErrorKind::ConnectionAborted.into());
                    }
                    Ok(())
                })
            })
            .await?;
        }
        AsyncRSocketStream::connected(registration)
    }
}

/// Experimental Tokio listener. See [`RSocketListener`] for backlog limitations.
pub struct AsyncRSocketListener {
    registration: Registration,
    local: SocketAddr,
}

impl AsyncRSocketListener {
    /// Return the bound listener address, including the assigned port.
    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// Wait for one incoming connection and return the stream and peer address.
    pub async fn accept(&mut self) -> io::Result<(AsyncRSocketStream, SocketAddr)> {
        let registration = &self.registration;
        struct Wait<'a>(&'a Registration);
        impl Drop for Wait<'_> {
            fn drop(&mut self) {
                let mut state = self.0.source.state.lock().unwrap();
                if state.waiters[READ].take().is_some() {
                    self.0.shared.signal();
                }
            }
        }
        let _guard = Wait(registration);
        let accept = poll_fn(|cx| {
            registration.poll(cx, READ, Shared::signal, |state| {
                if std::mem::take(&mut state.events)
                    & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)
                    != 0
                {
                    return Err(io::Error::other("rsocket listener failed"));
                }
                let Some(Endpoint::Listener(listener)) = &state.endpoint else {
                    unreachable!()
                };
                listener.socket.accept()
            })
        });
        let socket = if registration.shared.control.is_some() {
            // The native accept service may consume the CM wakeup before it queues
            // the child. Recheck via eventfd only while this accept is pending.
            tokio::pin!(accept);
            loop {
                tokio::select! {
                    result = &mut accept => break result?,
                    _ = tokio::time::sleep(Duration::from_millis(20)) => registration.shared.signal(),
                }
            }
        } else {
            accept.await?
        };
        let child = Registration::new(
            &registration.shared,
            Endpoint::Stream(RSocketStream::new(socket)),
        )?;
        child
            .source
            .state
            .lock()
            .unwrap()
            .stream()
            .set_nonblocking(true)?;
        let stream = AsyncRSocketStream::connected(child)?;
        let peer = stream.peer;
        Ok((stream, peer))
    }
}

/// A Tokio byte stream backed by nonblocking librdmacm calls.
pub struct AsyncRSocketStream {
    registration: Registration,
    local: SocketAddr,
    peer: SocketAddr,
}

impl AsyncRSocketStream {
    fn connected(registration: Registration) -> io::Result<Self> {
        let (local, peer) = {
            let mut state = registration.source.state.lock().unwrap();
            let stream = state.stream();
            (stream.local_addr()?, stream.peer_addr()?)
        };
        Ok(Self {
            registration,
            local,
            peer,
        })
    }

    /// Return the local address captured during connection setup.
    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// Return the remote address captured during connection setup.
    pub fn peer_addr(&self) -> SocketAddr {
        self.peer
    }

    fn poll_io<T>(
        &self,
        cx: &Context<'_>,
        dir: usize,
        op: impl FnOnce(&mut RSocketStream) -> io::Result<T>,
    ) -> Poll<io::Result<T>> {
        self.registration.poll(cx, dir, Shared::signal_io, |state| {
            op(state.stream_for_io()?)
        })
    }
}

impl AsyncRead for AsyncRSocketStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let n = ready!(self.poll_io(cx, READ, |stream| stream.read(buf.initialize_unfilled())))?;
        buf.advance(n);
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for AsyncRSocketStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        self.poll_io(cx, WRITE, |stream| stream.write(buf))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_io(cx, WRITE, Write::flush)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let source = &self.registration.source;
        self.registration.poll(cx, WRITE, Shared::signal, |state| {
            let stream = state.stream_for_io()?;
            if stream.write_closed || stream.terminal_error.is_some() {
                return stream.check_error();
            }
            let Some(Endpoint::Stream(mut stream)) = state.endpoint.take() else {
                unreachable!()
            };
            let owner = source.clone();
            source.runtime.spawn_blocking(move || {
                if let Err(error) = stream.shutdown(Shutdown::Write) {
                    stream
                        .terminal_error
                        .get_or_insert(error.raw_os_error().unwrap_or(libc::EIO));
                }
                let waiters = {
                    let mut state = owner.state.lock().unwrap();
                    state.endpoint = Some(Endpoint::Stream(stream));
                    state.take_waiters()
                };
                wake(waiters);
            });
            Err(io::ErrorKind::WouldBlock.into())
        })
    }
}
