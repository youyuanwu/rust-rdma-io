//! Completion-based RDMA. Applications explicitly spawn [`RdmaDriver::run`].
//! Use [`resolve_context`] or [`crate::cm::RdmaCmDeviceList`] for CM connections.

#[cfg(test)]
macro_rules! require_rdma_device {
    () => {
        require_rdma_device!("", "a local RDMA device", false)
    };
    (loopback) => {
        require_rdma_device!("", "an SIW or RXE device for RC loopback", true)
    };
    (rxe) => {
        require_rdma_device!("rxe", "an RXE device for RC loopback", true)
    };
    ($prefix:literal, $requirement:literal, $software_only:literal) => {{
        let devices = crate::device::devices().expect("enumerate RDMA devices");
        let software =
            |d: &crate::device::Device| d.name().starts_with("siw") || d.name().starts_with("rxe");
        assert!(
            std::env::var_os("RDMA_REQUIRE_PROVIDER").is_none_or(|v| v != "1")
                || devices.iter().any(software),
            "RDMA_REQUIRE_PROVIDER=1 but no rxe/siw software RDMA device is available"
        );
        let device = if $prefix.is_empty()
            && let Some(name) = std::env::var_os("RDMA_V3_TEST_DEVICE")
        {
            devices
                .iter()
                .find(|d| d.name() == name)
                .expect("RDMA_V3_TEST_DEVICE must name a local RDMA device")
        } else {
            let Some(device) = devices
                .iter()
                .filter(|d| d.name().starts_with($prefix) && (!$software_only || software(d)))
                .min_by_key(|d| !software(d))
            else {
                tracing::warn!("SKIPPED: test requires {}", $requirement);
                return;
            };
            device
        };
        std::sync::Arc::new(device.open().expect("open RDMA device"))
    }};
}

mod buf;
mod cm;
mod completion;
mod driver;
mod events;
pub mod op;
mod post;
mod provider;
mod qp;
mod reactor;
mod receive;
mod registry;
mod remote;
mod shared;
pub mod stream;
mod submitted;

pub use crate::cm::CmHandshake;
pub use buf::{
    PoolConfig, RdmaBuf, RdmaBufMut, ReceivedBuf, RegisteredBuf, RegisteredBufPool,
    RegisteredBufRanges, RegisteredSlice,
};
pub use cm::resolve_context;
pub use driver::{
    CompletionMode, ConnectionOptions, DriverBuilder, DriverHandle, Listener, QueueDepths,
    RdmaDriver,
};
pub use op::{Operation, RecvEvent};
pub use post::PostError;
pub(crate) use provider::ProviderCache;
pub use qp::{CloseReason, PreparedQueuePair, QpCapabilities, QueuePair};
pub use reactor::{FdNotifier, Reactor};
#[cfg(feature = "tokio")]
pub use reactor::{TokioFdNotifier, TokioReactor};
pub use remote::{
    ExportId, ExportedRegion, ExportedWords, PreparedExport, RegisteredWords, RemoteAccess,
    RemoteRegion, SharedExport,
};
pub use shared::SharedRegisteredMemory;
pub use submitted::Submitted;
