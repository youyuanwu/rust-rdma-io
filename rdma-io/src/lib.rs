//! Safe Rust API for RDMA (libibverbs + librdmacm).
//!
//! Provides RAII wrappers for RDMA resources with `Arc`-based ownership
//! to enforce correct destruction order.
//!
//! Prefer [`v3`] for async operations and streams. The legacy async API is
//! being retired; its transport adapters and atomic verbs remain available.

pub mod cm;
pub mod comp_channel;
pub mod cq;
pub mod device;
pub mod error;
pub mod mr;
pub mod mw;
pub mod pd;
pub mod qp;
pub mod v3;
pub mod wc;
pub mod wr;

#[cfg(feature = "tokio")]
pub mod async_cm;
#[cfg(feature = "async")]
pub mod async_cq;
#[cfg(feature = "async")]
pub mod async_qp;
#[cfg(feature = "async")]
pub mod async_stream;
#[cfg(feature = "async")]
pub mod completion_source;
#[cfg(feature = "async")]
pub mod conn_slot;
#[cfg(feature = "async")]
pub mod core_driver;
#[cfg(feature = "async")]
pub mod credit_ring_transport;
#[cfg(feature = "async")]
pub mod read_ring_transport;
#[cfg(feature = "async")]
pub mod send_recv_transport;
#[cfg(feature = "tokio")]
pub mod tokio_notifier;
#[cfg(feature = "async")]
pub mod transport;
#[cfg(feature = "async")]
pub mod transport_common;

pub use error::{Error, Result};
