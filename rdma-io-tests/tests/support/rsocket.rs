use rdma_io_rsocket::RSocketStream;
use rdma_io_tests::test_helpers::retry_addr_in_use_sync;
use std::net::SocketAddr;
use std::process::Command;

pub fn connect_to(addr: SocketAddr) -> RSocketStream {
    retry_addr_in_use_sync("rsocket connect", || Ok(RSocketStream::connect(addr)?)).unwrap()
}

/// Bound native waits independently of Tokio timers and isolate native state.
pub fn isolated(test: fn()) {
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
