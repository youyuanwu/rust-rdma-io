//! Byte streams built on v3 operations and connection-owned progress.

mod credit;
mod lifecycle;
mod read;
pub mod ring;
mod ring_io;
pub mod rrsocket;
mod send_recv;

pub use credit::{CreditRingConfig, CreditRingDriver, CreditRingStream};
pub use read::{ReadRingConfig, ReadRingDriver, ReadRingStream};
pub use rrsocket::{RrsocketConfig, RrsocketDriver, RrsocketStream};
pub use send_recv::{SendRecvConfig, SendRecvDriver, SendRecvStream};

use crate::v3::{PostError, RdmaBufMut, RegisteredBuf};
use crate::{Error, Result};
use std::io::IoSlice;
use std::sync::{Arc, Weak};

/// Default receive ring and outbound payload storage per connection.
pub const DEFAULT_RING_CAPACITY: usize = 128 * 1024;

/// Default maximum payload per WRITE for both ring streams.
pub const DEFAULT_RING_MAX_MESSAGE_SIZE: usize = 4096;

trait AbortTarget: Send + Sync {
    fn abort(&self);
}

/// Abort-only authority for one stream. Clones neither keep the connection
/// alive nor allow posting work or accessing application data.
#[derive(Clone)]
pub struct StreamAbort(Weak<dyn AbortTarget>);

impl StreamAbort {
    fn new(target: &Arc<impl AbortTarget + 'static>) -> Self {
        let weak = Arc::downgrade(target);
        Self(weak)
    }

    /// Request forced shutdown. Returns false if the stream state is gone.
    /// Neither outcome establishes successful shutdown or DMA retirement.
    pub fn abort(&self) -> bool {
        let Some(target) = self.0.upgrade() else {
            return false;
        };
        target.abort();
        true
    }
}

/// Connection role, independent of which endpoint finishes writing first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamRole {
    Connector,
    Acceptor,
}

fn post_error<T>(error: PostError<T>) -> Error {
    match error {
        PostError::Rejected(error, _) | PostError::Fault(error) => error,
    }
}

fn flushed<T>(result: &Result<T>) -> bool {
    matches!(
        result,
        Err(Error::WorkCompletion {
            status: rdma_io_sys::IBV_WC_WR_FLUSH_ERR,
            ..
        })
    )
}

fn gather(slot: &mut RegisteredBuf, bufs: &[IoSlice<'_>], limit: usize) -> crate::Result<usize> {
    let mut n = 0;
    for buf in bufs {
        let size = buf.len().min(limit - n);
        slot.as_mut_slice()[n..n + size].copy_from_slice(&buf[..size]);
        n += size;
        if n == limit {
            break;
        }
    }
    slot.set_len(n)?;
    Ok(n)
}
