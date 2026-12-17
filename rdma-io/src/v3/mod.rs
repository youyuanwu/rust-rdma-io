//! Completion-based RDMA. The direct posting path is internal until the
//! driver owns queue-pair creation, completion progress and teardown.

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
pub mod op;
mod post;
mod registry;
mod submitted;

pub use buf::{PoolConfig, RdmaBuf, RdmaBufMut, RegisteredBuf, RegisteredBufPool, RegisteredSlice};
pub use op::{Operation, RecvEvent};
pub use submitted::Submitted;
