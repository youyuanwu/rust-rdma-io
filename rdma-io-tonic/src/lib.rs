//! Tonic gRPC over caller-driven `rdma_io::v3` byte streams.
//!
//! Run the driver throughout the lifetime of the server or channel. Each
//! factory opens one connection, including on reconnect. For graceful
//! transport shutdown, drive each connection driver independently.
//! Check its result before
//! stopping the RDMA driver. The adapters never spawn tasks.
//!
//! ```no_run
//! use std::sync::Arc;
//! use rdma_io::v3::{DriverHandle, stream::{SendRecvConfig, SendRecvStream}};
//! use rdma_io_tonic::{RdmaConnector, RdmaIncoming};
//! use tonic::transport::Endpoint;
//!
//! # async fn example(handle: DriverHandle) -> Result<(), Box<dyn std::error::Error>> {
//! let config = SendRecvConfig::default();
//! let tasks = Arc::new(std::sync::Mutex::new(tokio::task::JoinSet::new()));
//! let listener = Arc::new(handle.listen("10.0.0.1:50051".parse()?).await?);
//! let server_tasks = tasks.clone();
//! let incoming = RdmaIncoming::new(move || {
//!     let listener = listener.clone();
//!     let tasks = server_tasks.clone();
//!     async move {
//!         let (stream, connection) = SendRecvStream::accept(&listener, config).await?;
//!         tasks.lock().unwrap().spawn(connection);
//!         Ok(stream)
//!     }
//! });
//! // Server::builder().add_service(svc).serve_with_incoming(incoming).await?;
//!
//! let client_tasks = tasks.clone();
//! let connector = RdmaConnector::new(move |addr| {
//!     let driver = handle.clone();
//!     let tasks = client_tasks.clone();
//!     async move {
//!         let (stream, connection) = SendRecvStream::connect(&driver, addr, config).await?;
//!         tasks.lock().unwrap().spawn(connection);
//!         Ok(stream)
//!     }
//! });
//! let channel = Endpoint::from_static("http://10.0.0.1:50051")
//!     .connect_with_connector(connector).await?;
//! // After stopping admission and releasing all channels, under a deadline:
//! drop(channel);
//! let mut pending = std::mem::take(&mut *tasks.lock().unwrap());
//! while let Some(result) = pending.join_next().await { result??; }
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
pub use stream::{RdmaConnectInfo, TokioRdmaStream};
