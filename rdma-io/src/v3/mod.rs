//! Completion-based RDMA. Registered buffers are available first.

mod buf;

pub use buf::{PoolConfig, RdmaBuf, RdmaBufMut, RegisteredBuf, RegisteredBufPool, RegisteredSlice};
