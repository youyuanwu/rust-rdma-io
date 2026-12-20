//! Safe Rust API for RDMA (libibverbs + librdmacm).
//!
//! Provides RAII wrappers for RDMA resources with `Arc`-based ownership
//! to enforce correct destruction order.
//!
//! Prefer [`v3`] for async operations and streams. The legacy async API is
//! being retired; standalone atomic verbs remain available.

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
#[cfg(feature = "tokio")]
pub mod tokio_notifier;

pub use error::{Error, Result};
