//! Tonic gRPC over caller-driven `rdma_io::v3` byte streams.
//!
//! Run the driver throughout the lifetime of the server or channel. Each
//! factory opens one connection, including on reconnect. For graceful
//! transport shutdown, use [`Handoff`] and drive its future independently.
//! Check its result before stopping the driver. The adapters never spawn
//! tasks. Without handoff, dropping an unfinished stream is abortive.
//!
//! ```no_run
//! use std::sync::Arc;
//! use rdma_io::v3::{DriverHandle, stream::{SendRecvConfig, SendRecvStream}};
//! use rdma_io_tonic::{RdmaConnector, RdmaIncoming};
//! use tonic::transport::Endpoint;
//!
//! # async fn example(handle: DriverHandle) -> Result<(), Box<dyn std::error::Error>> {
//! let config = SendRecvConfig::default();
//! let listener = Arc::new(handle.listen("10.0.0.1:50051".parse()?).await?);
//! let incoming = RdmaIncoming::new(move || {
//!     let listener = listener.clone();
//!     async move { SendRecvStream::accept(&listener, config).await }
//! });
//! // Server::builder().add_service(svc).serve_with_incoming(incoming).await?;
//!
//! let connector = RdmaConnector::new(move |addr| {
//!     let driver = handle.clone();
//!     async move { SendRecvStream::connect(&driver, addr, config).await }
//! });
//! let channel = Endpoint::from_static("http://10.0.0.1:50051")
//!     .connect_with_connector(connector).await?;
//! # Ok(())
//! # }
//! ```
//!
//! With the `tls` feature, pass the same connector and incoming stream to
//! `tonic_tls::openssl::TlsConnector` and `tonic_tls::openssl::TlsIncoming`.

mod connector;
mod incoming;
mod stream;

pub use connector::RdmaConnector;
pub use incoming::RdmaIncoming;
pub use stream::{Handoff, RdmaConnectInfo, TokioRdmaStream};
