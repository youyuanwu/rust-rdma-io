//! Byte streams built on the public v3 operation API.

mod credit;
mod read;
pub mod ring;
mod ring_io;
mod send_recv;

pub use credit::{CreditRingConfig, CreditRingProgress, CreditRingStream};
pub use read::{ReadRingConfig, ReadRingProgress, ReadRingStream};
pub use send_recv::{SendRecvConfig, SendRecvStream};

use crate::v3::{PostError, RdmaBufMut, RegisteredBuf};
use crate::{Error, Result};
use std::io::IoSlice;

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
