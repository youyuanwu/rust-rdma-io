//! Byte streams built on the public v3 operation API.

pub mod ring;
mod send_recv;

pub use send_recv::{SendRecvConfig, SendRecvStream};
