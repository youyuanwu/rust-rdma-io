//! Exercise a shared driver with a single Tokio runtime worker.

#[path = "support/rsocket.rs"]
mod support;

use futures_util::TryFutureExt;
use rdma_io::v3::stream::{RrsocketConfig, RrsocketStream};
use rdma_io::v3::{RdmaDriver, TokioReactor};
use rdma_io_rsocket::{
    AsyncRSocketListener, AsyncRSocketStream, RSocketDriver, RSocketDriverMode, RSocketHandle,
};
use rdma_io_tests::test_helpers::{bind_addr, connect_addr_for, retry_addr_in_use};
use rdma_io_tests::{require_software_rdma, require_v3_device};
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use support::{connect_to, isolated};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{sleep, timeout};

async fn listen(handle: &RSocketHandle) -> (AsyncRSocketListener, SocketAddr) {
    let listener = retry_addr_in_use("rsocket bind", || handle.bind(bind_addr()).err_into())
        .await
        .unwrap();
    let addr = connect_addr_for(Some(listener.local_addr()));
    (listener, addr)
}

async fn connect(handle: &RSocketHandle, addr: SocketAddr) -> rdma_io::Result<AsyncRSocketStream> {
    retry_addr_in_use("rsocket connect", || handle.connect(addr).err_into()).await
}

async fn rollover(
    stream: &mut (impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin),
    mask: u8,
) {
    const COUNT: usize = 65539;
    let (mut reader, mut writer) = tokio::io::split(stream);
    let send = async {
        // Each application write forces a distinct DATA notification.
        for i in 0..COUNT {
            writer.write_u8(i as u8 ^ mask).await.unwrap();
        }
    };
    let receive = async {
        let mut bytes = vec![0; COUNT];
        reader.read_exact(&mut bytes).await.unwrap();
        for (i, byte) in bytes.into_iter().enumerate() {
            assert_eq!(byte, i as u8 ^ !mask, "byte {i}");
        }
    };
    tokio::join!(send, receive);
}

async fn exchange(
    mut client: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    mut server: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
) {
    let request: Vec<_> = (0..524_301).map(|n| (n % 251) as u8).collect();
    let reply: Vec<_> = (0..393_233).map(|n| (n % 239) as u8).collect();
    let send = async {
        client.write_all(&request).await.unwrap();
        client.shutdown().await.unwrap();
        let mut bytes = Vec::new();
        client.read_to_end(&mut bytes).await.unwrap();
        assert_eq!(bytes.len(), reply.len());
        assert_eq!(bytes, reply);
    };
    let receive = async {
        let mut bytes = Vec::new();
        server.read_to_end(&mut bytes).await.unwrap();
        assert_eq!(bytes.len(), request.len());
        assert_eq!(bytes, request);
        server.write_all(&reply).await.unwrap();
        server.shutdown().await.unwrap();
        drop(server);
    };
    tokio::join!(send, receive);
}

enum MixedCase {
    NativeClient,
    NativeServer,
    DuplexRollover,
}

#[tokio::main(flavor = "current_thread")]
async fn mixed_rrsocket(case: MixedCase) {
    let ctx = require_v3_device!(ib);
    let (native, core) = RdmaDriver::builder()
        .reactor(TokioReactor)
        .build(ctx)
        .unwrap();
    let core = tokio::spawn(core.run());
    let (reference, poller) = RSocketDriver::with_mode(RSocketDriverMode::BusyPoll).unwrap();
    let poller = tokio::spawn(poller.run());
    let config = RrsocketConfig {
        send_capacity: 32769,
        receive_capacity: 65538,
        send_depth: 20,
        recv_window: 13,
    };
    let (mut stream, mut peer, driver) = if matches!(case, MixedCase::NativeServer) {
        let listener = retry_addr_in_use("rrsocket bind", || native.listen(bind_addr()))
            .await
            .unwrap();
        let addr = connect_addr_for(Some(listener.local_addr()));
        let (client, (server, driver)) = tokio::try_join!(
            connect(&reference, addr),
            RrsocketStream::accept(&listener, config)
        )
        .unwrap();
        (server, client, driver)
    } else {
        let (mut listener, addr) = listen(&reference).await;
        let ((client, driver), (server, _)) = tokio::try_join!(
            retry_addr_in_use("rrsocket connect", || RrsocketStream::connect(
                &native, addr, config
            )),
            listener.accept().err_into()
        )
        .unwrap();
        (client, server, driver)
    };
    let abort = stream.abort_handle();
    let progress = tokio::spawn(driver);
    let work = async {
        match case {
            MixedCase::NativeClient => exchange(stream, peer).await,
            MixedCase::NativeServer => exchange(peer, stream).await,
            MixedCase::DuplexRollover => {
                tokio::join!(rollover(&mut stream, 0x55), rollover(&mut peer, 0xaa));
                exchange(stream, peer).await;
            }
        }
    };
    // Leave time for the drivers to retire before the process watchdog.
    let timed_out = timeout(Duration::from_secs(10), work).await.is_err();
    if timed_out {
        abort.abort();
        native.abort();
    }
    let outcome = timeout(Duration::from_secs(5), progress).await;
    reference.shutdown();
    native.shutdown();
    poller.await.unwrap().unwrap();
    core.await.unwrap().unwrap();
    assert!(!timed_out, "rrsocket exchange timed out");
    outcome
        .expect("rrsocket retirement timed out")
        .unwrap()
        .unwrap();
}

#[test_log::test]
fn rrsocket_client_with_librdmacm_server() {
    isolated(|| mixed_rrsocket(MixedCase::NativeClient));
}

#[test_log::test]
fn librdmacm_client_with_rrsocket_server() {
    isolated(|| mixed_rrsocket(MixedCase::NativeServer));
}

#[test_log::test]
fn rrsocket_full_duplex_credit_rollover() {
    isolated(|| mixed_rrsocket(MixedCase::DuplexRollover));
}

#[tokio::main(flavor = "current_thread")]
async fn exercise(mode: RSocketDriverMode) {
    let (handle, driver) = RSocketDriver::with_mode(mode).unwrap();
    let progress = tokio::spawn(driver.run());
    let (mut listener, addr) = listen(&handle).await;
    assert!(
        timeout(Duration::from_millis(10), listener.accept())
            .await
            .is_err()
    );

    let (mut client, (mut server, peer)) =
        tokio::try_join!(connect(&handle, addr), listener.accept().err_into()).unwrap();
    assert_eq!(client.local_addr(), peer);
    assert_eq!(client.peer_addr(), server.local_addr());

    let (mut other, (mut sibling, _)) =
        tokio::try_join!(connect(&handle, addr), listener.accept().err_into()).unwrap();
    let pending = tokio::spawn(async move { other.read_u8().await.unwrap() });

    // Leave a stale read waiter on a live stream, then use its other direction.
    let mut reply = [0; 3];
    assert!(
        timeout(Duration::from_millis(10), client.read_exact(&mut reply))
            .await
            .is_err()
    );
    let payload: Vec<_> = (0..524_301).map(|i| (i % 251) as u8).collect();
    let mut received = Vec::new();
    let send = async {
        client.write_all(&payload).await.unwrap();
        client.shutdown().await.unwrap();
        client.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"ack");
        assert_eq!(client.read(&mut reply).await.unwrap(), 0);
    };
    let receive = async {
        sleep(Duration::from_millis(10)).await;
        server.read_to_end(&mut received).await.unwrap();
        assert!(received == payload);
        server.write_all(b"ack").await.unwrap();
        server.shutdown().await.unwrap();
    };
    tokio::join!(send, receive);
    sibling.write_u8(42).await.unwrap();
    assert_eq!(pending.await.unwrap(), 42);

    // Shutdown must wake an outstanding listener and reject new work.
    let (result, ()) = tokio::join!(listener.accept(), async {
        sleep(Duration::from_millis(10)).await;
        handle.shutdown();
        handle.shutdown();
    });
    assert_eq!(result.err().unwrap().kind(), ErrorKind::BrokenPipe);
    assert_eq!(
        handle.connect(addr).await.err().unwrap().kind(),
        ErrorKind::BrokenPipe
    );
    progress.await.unwrap().unwrap();
}

#[test_log::test]
fn blocking_streams() {
    require_software_rdma!();
    isolated(|| exercise(RSocketDriverMode::Blocking));
}

#[test_log::test]
fn busy_poll_streams() {
    require_software_rdma!();
    isolated(|| exercise(RSocketDriverMode::BusyPoll));
}

#[test_log::test]
fn cancelled_read_lets_busy_driver_park() {
    require_software_rdma!();
    isolated(|| {
        let parks = Arc::new(AtomicUsize::new(0));
        let observed = parks.clone();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .on_thread_park(move || {
                observed.fetch_add(1, Ordering::Relaxed);
            })
            .build()
            .unwrap();
        runtime.block_on(async {
            let (handle, driver) = RSocketDriver::with_mode(RSocketDriverMode::BusyPoll).unwrap();
            let progress = tokio::spawn(driver.run());
            let (mut listener, addr) = listen(&handle).await;
            let (mut client, (mut server, _)) =
                tokio::try_join!(connect(&handle, addr), listener.accept().err_into()).unwrap();
            tokio::select! {
                biased;
                _ = client.read_u8() => panic!("unexpected read completion"),
                _ = std::future::ready(()) => {}
            }
            parks.store(0, Ordering::Relaxed);
            sleep(Duration::from_millis(100)).await;
            assert!(
                parks.load(Ordering::Relaxed) > 0,
                "abandoned waiter kept spinning"
            );
            server.write_u8(71).await.unwrap();
            assert_eq!(client.read_u8().await.unwrap(), 71);
            handle.shutdown();
            progress.await.unwrap().unwrap();
        });
    });
}

#[test]
fn aborting_driver_releases_blocking_pool() {
    isolated(|| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let (handle, driver) = RSocketDriver::new().unwrap();
            let progress = tokio::spawn(driver.run());
            sleep(Duration::from_millis(20)).await;
            let queued = tokio::task::spawn_blocking(|| ());
            sleep(Duration::from_millis(10)).await;
            assert!(!queued.is_finished());
            progress.abort();
            assert!(progress.await.unwrap_err().is_cancelled());
            queued.await.unwrap();
            assert_eq!(
                handle.bind(bind_addr()).await.err().unwrap().kind(),
                ErrorKind::BrokenPipe
            );
        });
    });
}

#[test_log::test]
fn delayed_connection_wakes_idle_listener() {
    require_software_rdma!();
    isolated(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async {
                let (handle, driver) = RSocketDriver::new().unwrap();
                let progress = tokio::spawn(driver.run());
                let (mut listener, addr) = listen(&handle).await;
                let connect = async {
                    sleep(Duration::from_millis(120)).await;
                    tokio::task::spawn_blocking(move || {
                        let client = connect_to(addr);
                        (client, std::time::Instant::now())
                    })
                    .await
                    .unwrap()
                };
                let accept = async {
                    let (server, _) = listener.accept().await.unwrap();
                    (server, std::time::Instant::now())
                };
                let ((_client, connected), (_server, accepted)) = tokio::join!(connect, accept);
                assert!(accepted.saturating_duration_since(connected) < Duration::from_millis(250));
                handle.shutdown();
                progress.await.unwrap().unwrap();
            });
    });
}
