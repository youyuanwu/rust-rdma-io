//! Safe Rust API for RDMA (libibverbs + librdmacm).
//!
//! Provides RAII wrappers for RDMA resources with `Arc`-based ownership
//! to enforce correct destruction order.
//!
//! See [`v3`] for async operations and streams.

pub mod cm;
pub mod comp_channel;
pub mod cq;
pub mod device;
pub mod error;
pub mod mr;
pub mod mw;
pub mod pd;
pub mod qp;
#[cfg(all(test, feature = "tokio"))]
pub mod test_retry;
pub mod v3;
pub mod wc;
pub mod wr;

pub use error::{Error, Result};
