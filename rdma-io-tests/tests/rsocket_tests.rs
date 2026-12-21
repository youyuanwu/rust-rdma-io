//! End-to-end rsocket tests. Run blocking native calls in a bounded process.

use rdma_io_rsocket::{RSocketListener, RSocketStream};
use rdma_io_tests::require_software_rdma;
use rdma_io_tests::test_helpers::{bind_addr, connect_addr_for, local_ip, retry_addr_in_use_sync};
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr};
use std::process::Command;

fn isolated(test: fn()) {
    if std::env::var_os("RDMA_RSOCKET_TEST_CHILD").is_some() {
        test();
        return;
    }
    let status = Command::new("timeout")
        .arg("20s")
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--nocapture",
        ])
        .env("RDMA_RSOCKET_TEST_CHILD", "1")
        .status()
        .unwrap();
    assert!(status.success(), "rsocket subprocess: {status}");
}

fn listener() -> RSocketListener {
    retry_addr_in_use_sync("rsocket bind", || Ok(RSocketListener::bind(bind_addr())?)).unwrap()
}

fn connect(listener: &RSocketListener) -> RSocketStream {
    let addr = connect_addr_for(Some(listener.local_addr().unwrap()));
    connect_to(addr)
}

fn connect_to(addr: SocketAddr) -> RSocketStream {
    retry_addr_in_use_sync("rsocket connect", || Ok(RSocketStream::connect(addr)?)).unwrap()
}

unsafe extern "C" {
    fn rsocket_peer_listen(port: *mut u16) -> i32;
    fn rsocket_peer_exchange(listener: i32, ip: u32, port: u16) -> i32;
}

fn exchange(mut stream: RSocketStream) {
    stream.write_all(b"ping").unwrap();
    let mut buf = [0; 4];
    stream.read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"pong");
    assert_eq!(stream.read(&mut buf).unwrap(), 0);
}

#[test_log::test]
fn c_peer_in_both_roles() {
    require_software_rdma!();
    isolated(|| {
        let ip: Ipv4Addr = local_ip().parse().unwrap();
        let mut port = 0;
        let fd = unsafe { rsocket_peer_listen(&mut port) };
        assert!(fd >= 0, "C listen: {}", std::io::Error::last_os_error());
        let peer = std::thread::spawn(move || unsafe { rsocket_peer_exchange(fd, 0, 0) });
        exchange(connect_to(SocketAddr::new(ip.into(), port)));
        assert_eq!(peer.join().unwrap(), 0);

        let server = listener();
        let port = server.local_addr().unwrap().port();
        let peer =
            std::thread::spawn(move || unsafe { rsocket_peer_exchange(-1, ip.into(), port) });
        exchange(server.accept().unwrap().0);
        assert_eq!(peer.join().unwrap(), 0);
    });
}

#[test_log::test]
fn listener_drains_queued_children() {
    require_software_rdma!();
    isolated(|| {
        // Warm up librdmacm's process-wide service descriptors before counting.
        let warmup = listener();
        let client = connect(&warmup);
        drop(warmup.accept().unwrap());
        drop(client);
        drop(warmup);
        let open_fds = || std::fs::read_dir("/proc/self/fd").unwrap().count();
        let baseline = open_fds();
        for _ in 0..2 {
            let server = listener();
            let mut client = connect(&server);
            while !server.is_accept_ready().unwrap() {
                std::thread::yield_now();
            }
            drop(server);
            assert_eq!(client.read(&mut [0]).unwrap(), 0);
            drop(client);
            assert_eq!(open_fds(), baseline);
        }
    });
}

#[test_log::test]
fn nonblocking_io_and_half_close() {
    require_software_rdma!();
    isolated(|| {
        let mut listener = listener();
        listener.set_nonblocking(true).unwrap();
        assert!(!listener.is_accept_ready().unwrap());
        assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
        listener.set_nonblocking(false).unwrap();
        let mut client = connect(&listener);
        let (mut server, peer) = listener.accept().unwrap();
        assert_eq!(client.local_addr().unwrap(), peer);
        assert_eq!(server.peer_addr().unwrap(), peer);
        assert_eq!(client.peer_addr().unwrap(), server.local_addr().unwrap());

        let mut buf = [0; 5];
        server.set_nonblocking(true).unwrap();
        assert_eq!(server.read(&mut []).unwrap(), 0);
        assert_eq!(
            server.read(&mut buf).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        server.set_nonblocking(false).unwrap();
        client.write_all(b"hello").unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        assert_eq!(
            client.write(b"x").unwrap_err().kind(),
            ErrorKind::BrokenPipe
        );
        server.read_exact(&mut buf[..2]).unwrap();
        server.read_exact(&mut buf[2..]).unwrap();
        assert_eq!(&buf, b"hello");
        assert_eq!(server.read(&mut buf).unwrap(), 0);
        server.write_all(b"world").unwrap();
        server.shutdown(Shutdown::Write).unwrap();
        client.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"world");
        assert_eq!(client.read(&mut buf).unwrap(), 0);
    });
}

#[test_log::test]
fn transfer_across_ring_wraps() {
    require_software_rdma!();
    isolated(|| {
        let listener = listener();
        let mut client = connect(&listener);
        let (mut server, _) = listener.accept().unwrap();
        let payload: Vec<_> = (0..524_301).map(|i| (i % 251) as u8).collect();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                client.write_all(&payload).unwrap();
                client.flush().unwrap();
                client.shutdown(Shutdown::Write).unwrap();
            });
            let mut received = Vec::new();
            server.read_to_end(&mut received).unwrap();
            assert_eq!(received.len(), payload.len());
            assert!(received == payload, "payload mismatch after ring wrap");
        });
    });
}
