//! Experimental byte streams for peers using librdmacm's rsocket protocol.
//! These streams can communicate with `rdma_io::v3::stream::RrsocketStream`
//! on InfiniBand/RoCE. They cannot communicate with plain TCP, v3 SEND/RECV
//! or v3 read-ring peers.
//! For multiple connections, use a recent librdmacm. Server shutdown stalled
//! with four connections on Ubuntu's 50.0-2ubuntu0.2; upstream 66.0 completed
//! the same RXE test. Listener teardown still has [backlog limitations](RSocketListener).
//!
//! ```no_run
//! use rdma_io_rsocket::RSocketStream;
//! use std::io::{Read, Write};
//! use std::net::Shutdown;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut stream = RSocketStream::connect("192.0.2.1:8080".parse()?)?;
//! stream.write_all(b"hello")?;
//! stream.shutdown(Shutdown::Write)?;
//! let mut reply = [0; 5];
//! stream.read_exact(&mut reply)?;
//! # Ok(())
//! # }
//! ```

use rdma_io_sys as sys;
use socket2::SockAddr;
use std::cell::Cell;
use std::io::{self, Read, Write};
use std::marker::PhantomData;
use std::net::{Shutdown, SocketAddr};
use std::ptr;

#[cfg(feature = "tokio")]
mod driver;
#[cfg(feature = "tokio")]
pub use driver::{
    AsyncRSocketListener, AsyncRSocketStream, RSocketDriver, RSocketDriverMode, RSocketHandle,
};

fn check(result: i32) -> io::Result<i32> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

// Move ownership between threads, but do not allow concurrent calls on one
// handle. A librdmacm handle must be closed with rclose, never libc::close.
#[derive(Debug)]
struct Socket(i32, PhantomData<Cell<()>>);

impl Socket {
    fn new(addr: &SockAddr) -> io::Result<Self> {
        let handle = check(unsafe { sys::rsocket(addr.family().into(), libc::SOCK_STREAM, 0) })?;
        Ok(Self(handle, PhantomData))
    }

    fn accept(&self) -> io::Result<Self> {
        let handle = check(unsafe { sys::raccept(self.0, ptr::null_mut(), ptr::null_mut()) })?;
        Ok(Self(handle, PhantomData))
    }

    fn address(&self, peer: bool) -> io::Result<SocketAddr> {
        let query = if peer {
            sys::rgetpeername
        } else {
            sys::rgetsockname
        };
        // SAFETY: Both calls fill the provided storage with an IPv4 or IPv6 address.
        let (_, addr) = unsafe {
            SockAddr::try_init(|storage, len| check(query(self.0, storage.cast(), len)))
        }?;
        addr.as_socket().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "rsocket returned a non-IP address",
            )
        })
    }

    fn set_nonblocking(&self, enabled: bool) -> io::Result<()> {
        let flags = check(unsafe { sys::rfcntl(self.0, libc::F_GETFL) })?;
        let flags = if enabled {
            flags | libc::O_NONBLOCK
        } else {
            flags & !libc::O_NONBLOCK
        };
        check(unsafe { sys::rfcntl(self.0, libc::F_SETFL, flags) })?;
        Ok(())
    }

    fn take_error(&self) -> io::Result<i32> {
        let mut code = 0i32;
        let mut len = size_of::<i32>() as libc::socklen_t;
        // SAFETY: SO_ERROR returns a single int and clears the native error.
        check(unsafe {
            sys::rgetsockopt(
                self.0,
                libc::SOL_SOCKET,
                libc::SO_ERROR,
                (&raw mut code).cast(),
                &mut len,
            )
        })?;
        Ok(code)
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        let rc = unsafe { sys::rclose(self.0) };
        if rc != 0 {
            let error = if rc < 0 {
                io::Error::last_os_error()
            } else {
                io::Error::from_raw_os_error(rc)
            };
            tracing::error!(%error, "rclose failed");
        }
    }
}

/// An experimental rsocket listener. Stop incoming connections before dropping
/// it: librdmacm 50 can leak children queued concurrently with listener close.
#[derive(Debug)]
pub struct RSocketListener {
    socket: Socket,
}

impl RSocketListener {
    /// Bind to a local RDMA address. Port zero requests an ephemeral port.
    pub fn bind(addr: SocketAddr) -> io::Result<Self> {
        let addr = SockAddr::from(addr);
        let socket = Socket::new(&addr)?;
        check(unsafe { sys::rbind(socket.0, addr.as_ptr().cast(), addr.len()) })?;
        check(unsafe { sys::rlisten(socket.0, libc::SOMAXCONN) })?;
        Ok(Self { socket })
    }

    /// Query the bound address, including the assigned port when binding to port zero.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.address(false)
    }

    /// Set whether accept returns `WouldBlock` when no connection is queued.
    pub fn set_nonblocking(&mut self, enabled: bool) -> io::Result<()> {
        self.socket.set_nonblocking(enabled)
    }

    /// Check for queued connections without waiting or consuming a connection.
    pub fn is_accept_ready(&self) -> io::Result<bool> {
        let mut poll = libc::pollfd {
            fd: self.socket.0,
            events: libc::POLLIN,
            revents: 0,
        };
        check(unsafe { sys::rpoll(&mut poll, 1, 0) })?;
        if poll.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
            return Err(io::Error::other("rsocket listener poll failed"));
        }
        Ok(poll.revents & libc::POLLIN != 0)
    }

    /// Accept one connection. The returned stream starts in blocking mode.
    pub fn accept(&self) -> io::Result<(RSocketStream, SocketAddr)> {
        let socket = self.socket.accept()?;
        socket.set_nonblocking(false)?;
        let peer = socket.address(true)?;
        Ok((RSocketStream::new(socket), peer))
    }

    fn drain(&self) -> io::Result<()> {
        self.socket.set_nonblocking(true)?;
        loop {
            match self.socket.accept() {
                Ok(child) => drop(child),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for RSocketListener {
    fn drop(&mut self) {
        // librdmacm closes the accept queue without closing the children in it.
        if let Err(error) = self.drain() {
            tracing::error!(%error, "failed to drain rsocket listener");
        }
    }
}

/// An owned rsocket byte stream. Shutdown and close can block even when
/// nonblocking I/O is enabled.
#[derive(Debug)]
pub struct RSocketStream {
    socket: Socket,
    terminal_error: Option<i32>,
    write_closed: bool,
}

impl RSocketStream {
    fn new(socket: Socket) -> Self {
        Self {
            socket,
            terminal_error: None,
            write_closed: false,
        }
    }

    /// Open a blocking rsocket connection to the specified RDMA peer.
    pub fn connect(addr: SocketAddr) -> io::Result<Self> {
        let addr = SockAddr::from(addr);
        let socket = Socket::new(&addr)?;
        check(unsafe { sys::rconnect(socket.0, addr.as_ptr().cast(), addr.len()) })?;
        Ok(Self::new(socket))
    }

    /// Query the local end of this connection.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.address(false)
    }

    /// Query the remote end of this connection.
    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        self.socket.address(true)
    }

    /// Make reads and writes return `WouldBlock` instead of waiting when enabled.
    pub fn set_nonblocking(&mut self, enabled: bool) -> io::Result<()> {
        self.socket.set_nonblocking(enabled)
    }

    /// Shut down the selected direction or both directions. This call may block.
    pub fn shutdown(&mut self, how: Shutdown) -> io::Result<()> {
        let direction = match how {
            Shutdown::Read => libc::SHUT_RD,
            Shutdown::Write => libc::SHUT_WR,
            Shutdown::Both => libc::SHUT_RDWR,
        };
        check(unsafe { sys::rshutdown(self.socket.0, direction) })?;
        self.write_closed |= how != Shutdown::Read;
        self.check_error()
    }

    fn check_error(&mut self) -> io::Result<()> {
        if self.terminal_error.is_none() {
            let code = self.socket.take_error()?;
            if code != 0 {
                self.terminal_error = Some(code);
            }
        }
        match self.terminal_error {
            Some(code) => Err(io::Error::from_raw_os_error(code)),
            None => Ok(()),
        }
    }

    fn transferred(&mut self, count: isize) -> io::Result<usize> {
        if count < 0 {
            let error = io::Error::last_os_error();
            if let Some(code) = self.terminal_error {
                return Err(io::Error::from_raw_os_error(code));
            }
            if !matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) {
                self.check_error()?;
            }
            return Err(error);
        }
        // A failed completion can also return zero. Deliver queued bytes first.
        if count == 0 {
            self.check_error()?;
        }
        Ok(count as usize)
    }
}

impl Read for RSocketStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let count = unsafe { sys::rrecv(self.socket.0, buf.as_mut_ptr().cast(), buf.len(), 0) };
        self.transferred(count)
    }
}

impl Write for RSocketStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if let Some(code) = self.terminal_error {
            return Err(io::Error::from_raw_os_error(code));
        }
        if self.write_closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let count = unsafe { sys::rsend(self.socket.0, buf.as_ptr().cast(), buf.len(), 0) };
        self.transferred(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        // No Rust-side buffering. Acceptance by rsend is not a peer acknowledgement.
        self.check_error()
    }
}
