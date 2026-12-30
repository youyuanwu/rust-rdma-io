//! Ring wire formats and per-direction protocol state, independent of the driver.
//!
//! These helpers neither publish memory nor authorize access to a remote-write
//! grant. A protocol error is terminal: abort the connection rather than
//! continuing past a gap. Only `WouldBlock` is retryable.

#![forbid(unsafe_code)]

mod control;
mod ledger;
mod read;
mod receive;
mod wire;

pub(super) use control::{CONTROL_WORDS, FIN, READY, READY_WORD, ReadFeedback};
pub use read::ReadWindow;
pub use receive::{ReceiveRing, RecordId};
pub(super) const DEFAULT_RECV_PIPELINE: usize = 128;
pub(super) const MAX_RING_CAPACITY: usize = 1024 * 1024;
pub use wire::{RingWrite, TOKEN_SIZE, decode_read_token, encode_read_token};

#[cfg(test)]
mod tests;
