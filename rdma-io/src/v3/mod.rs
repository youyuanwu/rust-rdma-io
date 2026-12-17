//! Completion-based RDMA. Applications explicitly spawn [`RdmaDriver::run`].
//! Connection setup and direct posting remain internal until CM integration.

#[cfg(test)]
macro_rules! require_rdma_device {
    () => {
        require_rdma_device!("", "a local RDMA device")
    };
    (rxe) => {
        require_rdma_device!("rxe", "an RXE device for RC loopback")
    };
    ($prefix:literal, $requirement:literal) => {{
        let devices = crate::device::devices().expect("enumerate RDMA devices");
        let software =
            |d: &crate::device::Device| d.name().starts_with("siw") || d.name().starts_with("rxe");
        assert!(
            std::env::var_os("RDMA_REQUIRE_PROVIDER").is_none_or(|v| v != "1")
                || devices.iter().any(software),
            "RDMA_REQUIRE_PROVIDER=1 but no rxe/siw software RDMA device is available"
        );
        let Some(device) = devices
            .iter()
            .filter(|d| d.name().starts_with($prefix))
            .min_by_key(|d| !software(d))
        else {
            tracing::warn!("SKIPPED: test requires {}", $requirement);
            return;
        };
        std::sync::Arc::new(device.open().expect("open RDMA device"))
    }};
}

mod buf;
mod completion;
mod driver;
mod events;
pub mod op;
mod post;
mod reactor;
mod registry;
mod submitted;

pub use buf::{PoolConfig, RdmaBuf, RdmaBufMut, RegisteredBuf, RegisteredBufPool, RegisteredSlice};
pub use driver::{CompletionMode, DriverBuilder, DriverHandle, RdmaDriver};
pub use op::{Operation, RecvEvent};
#[cfg(feature = "tokio")]
pub use reactor::TokioReactor;
pub use reactor::{FdNotifier, Reactor};
pub use submitted::Submitted;
