use crate::v3::{RemoteAccess, RemoteRegion};
use crate::{Error, Result};

pub(super) fn check_capacity(capacity: usize, gap: usize) -> Result<()> {
    if capacity <= gap || capacity > 1 << 16 {
        return Err(Error::InvalidArg("invalid ring capacity".into()));
    }
    Ok(())
}

pub(super) fn check_credit_window(capacity: usize, window: usize) -> Result<()> {
    check_capacity(capacity, 0)?;
    if !(1..=capacity).contains(&window) {
        return Err(Error::InvalidArg("invalid credit window".into()));
    }
    Ok(())
}

fn check_ring(ring: RemoteRegion, gap: usize) -> Result<()> {
    check_capacity(ring.capacity(), gap)?;
    if ring.access() != RemoteAccess::Write {
        return Err(Error::InvalidArg("expected a write-only ring grant".into()));
    }
    Ok(())
}

fn check_head(ring: RemoteRegion, head: RemoteRegion) -> Result<()> {
    if head.capacity() != 4
        || head.access() != RemoteAccess::Read
        || !head.addr().is_multiple_of(4)
        || head.rkey() == ring.rkey()
        || (head.addr() < ring.addr() + ring.capacity() as u64
            && ring.addr() < head.addr() + head.capacity() as u64)
    {
        return Err(Error::InvalidArg(
            "expected a separate aligned read-only head".into(),
        ));
    }
    Ok(())
}

/// Encode the credit ring's version-1 setup SEND.
pub fn encode_credit_token(ring: RemoteRegion) -> Result<[u8; 20]> {
    check_ring(ring, 0)?;
    let mut token = [0; 20];
    token[0] = 1;
    token[4..12].copy_from_slice(&ring.addr().to_le_bytes());
    token[12..16].copy_from_slice(&ring.rkey().to_le_bytes());
    token[16..20].copy_from_slice(&(ring.capacity() as u32).to_le_bytes());
    Ok(token)
}

/// Decode the exact payload of a credit-ring token, not the receive slot capacity.
pub fn decode_credit_token(token: &[u8]) -> Result<RemoteRegion> {
    if token.len() != 20 || token[..4] != [1, 0, 0, 0] {
        return Err(Error::ConnectionFault("invalid credit-ring token"));
    }
    let ring = RemoteRegion::new(
        u64::from_le_bytes(token[4..12].try_into().unwrap()),
        u32::from_le_bytes(token[12..16].try_into().unwrap()),
        u32::from_le_bytes(token[16..20].try_into().unwrap()) as usize,
        RemoteAccess::Write,
    )?;
    check_ring(ring, 0)?;
    Ok(ring)
}

/// Encode the read ring's version-2 setup SEND. Capacity precedes the ring key.
pub fn encode_read_token(ring: RemoteRegion, head: RemoteRegion) -> Result<[u8; 32]> {
    check_ring(ring, 1)?;
    check_head(ring, head)?;
    let mut token = [0; 32];
    token[0] = 2;
    token[4..12].copy_from_slice(&ring.addr().to_le_bytes());
    token[12..16].copy_from_slice(&(ring.capacity() as u32).to_le_bytes());
    token[16..20].copy_from_slice(&ring.rkey().to_le_bytes());
    token[20..28].copy_from_slice(&head.addr().to_le_bytes());
    token[28..32].copy_from_slice(&head.rkey().to_le_bytes());
    Ok(token)
}

/// Decode the payload ring and native-endian four-byte head descriptors.
pub fn decode_read_token(token: &[u8]) -> Result<(RemoteRegion, RemoteRegion)> {
    if token.len() != 32 || token[..4] != [2, 0, 0, 0] {
        return Err(Error::ConnectionFault("invalid read-ring token"));
    }
    let ring = RemoteRegion::new(
        u64::from_le_bytes(token[4..12].try_into().unwrap()),
        u32::from_le_bytes(token[16..20].try_into().unwrap()),
        u32::from_le_bytes(token[12..16].try_into().unwrap()) as usize,
        RemoteAccess::Write,
    )?;
    let head = RemoteRegion::new(
        u64::from_le_bytes(token[20..28].try_into().unwrap()),
        u32::from_le_bytes(token[28..32].try_into().unwrap()),
        4,
        RemoteAccess::Read,
    )?;
    check_ring(ring, 1)?;
    check_head(ring, head)?;
    Ok((ring, head))
}

/// One WRITE_WITH_IMM. An empty payload skips the suffix before wrap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RingWrite {
    pub(super) offset: usize,
    pub(super) len: usize,
}

impl RingWrite {
    pub fn offset(self) -> usize {
        self.offset
    }

    pub fn payload_len(self) -> usize {
        self.len
    }

    /// Raw verbs bits; do not byte-swap this value.
    pub fn immediate(self) -> u32 {
        ((self.offset as u32) << 16) | self.len as u32
    }

    pub(super) fn span(self, capacity: usize) -> usize {
        if self.len == 0 {
            capacity - self.offset
        } else {
            self.len
        }
    }
}
