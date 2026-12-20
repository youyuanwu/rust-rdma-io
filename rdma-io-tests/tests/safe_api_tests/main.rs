//! Safe API (rdma-io) integration tests against software RDMA devices (siw/rxe).

use rdma_io::device;
use rdma_io::v3::{
    CompletionMode, ConnectionOptions, DriverHandle, PoolConfig, QueueDepths, QueuePair, RdmaBuf,
    RdmaBufMut, RdmaDriver, RegisteredBuf, RegisteredBufPool, TokioReactor,
};
use rdma_io_tests::require_v3_device;
use rdma_io_tests::test_helpers::{bind_addr, connect_addr_for, retry_addr_in_use};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

async fn listen_v3(handle: &DriverHandle) -> rdma_io::v3::Listener {
    retry_addr_in_use("v3 listener bind", || handle.listen(bind_addr()))
        .await
        .expect("CM listener bind failed")
}

async fn connect_v3(handle: &DriverHandle, addr: SocketAddr) -> rdma_io::Result<QueuePair> {
    retry_addr_in_use("v3 connect", || handle.connect(addr)).await
}

const SHARED_FD: CompletionMode = CompletionMode::SharedFd(QueueDepths {
    send: 256,
    recv: 256,
});
const V3_MODES: [CompletionMode; 3] = [CompletionMode::Fd, SHARED_FD, CompletionMode::BusyPoll];

async fn explicit_pair(handle: &DriverHandle) -> (QueuePair, QueuePair) {
    let listener = listen_v3(handle).await;
    let addr = connect_addr_for(Some(listener.local_addr()));
    tokio::try_join!(connect_v3(handle, addr), listener.accept()).unwrap()
}

async fn run_v3_modes(
    ctx: Arc<device::Context>,
    case: impl AsyncFn(DriverHandle, tokio::task::JoinHandle<rdma_io::Result<()>>),
) {
    for mode in V3_MODES {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (handle, driver) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .completion_mode(mode)
                .build(ctx.clone())
                .unwrap();
            case(handle, tokio::spawn(driver.run())).await;
        })
        .await
        .unwrap_or_else(|_| panic!("{mode:?} test timed out"));
    }
}

mod buffers;
mod connections;
mod one_sided;
mod resources;
mod rings;
mod send_recv;
