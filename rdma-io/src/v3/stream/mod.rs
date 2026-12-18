//! Byte streams built on the public v3 operation API.

mod credit;
pub mod ring;
mod send_recv;

pub use credit::{CreditRingConfig, CreditRingProgress, CreditRingStream};
pub use send_recv::{SendRecvConfig, SendRecvStream};

use crate::v3::{RdmaBufMut, RegisteredBuf};
use std::io::IoSlice;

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
