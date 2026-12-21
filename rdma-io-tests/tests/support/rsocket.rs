use std::process::Command;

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
