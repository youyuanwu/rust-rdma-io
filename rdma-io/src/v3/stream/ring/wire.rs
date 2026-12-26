use crate::v3::{RemoteAccess, RemoteRegion};
use crate::{Error, Result};

pub(super) fn check_capacity(capacity: usize, gap: usize) -> Result<()> {
    if capacity <= gap || capacity > super::MAX_RING_CAPACITY {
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

pub const TOKEN_SIZE: usize = 32;
const CREDIT_TAG: u8 = 5;
const READ_TAG: u8 = 6;

fn check_grants(tag: u8, ring: RemoteRegion, control: RemoteRegion) -> Result<()> {
    check_capacity(ring.capacity(), usize::from(tag == READ_TAG))?;
    if ring.access() != RemoteAccess::Write {
        return Err(Error::InvalidArg("expected a write-only ring grant".into()));
    }
    if control.capacity() != 8
        || control.access() != RemoteAccess::Read
        || !control.addr().is_multiple_of(4)
        || control.rkey() == ring.rkey()
        || (control.addr() < ring.addr() + ring.capacity() as u64
            && ring.addr() < control.addr() + control.capacity() as u64)
    {
        return Err(Error::InvalidArg(
            "expected a separate aligned eight-byte read-only control region".into(),
        ));
    }
    Ok(())
}

/// Encode a credit-ring setup SEND with a separate read-only control region.
pub fn encode_credit_token(ring: RemoteRegion, control: RemoteRegion) -> Result<[u8; TOKEN_SIZE]> {
    encode_token(CREDIT_TAG, ring, control)
}

/// Decode the credit ring's payload and control descriptors, in that order.
pub fn decode_credit_token(token: &[u8]) -> Result<(RemoteRegion, RemoteRegion)> {
    decode_token(CREDIT_TAG, token)
}

/// Encode a read-ring setup SEND. The first control word is the consumed head.
pub fn encode_read_token(ring: RemoteRegion, control: RemoteRegion) -> Result<[u8; TOKEN_SIZE]> {
    encode_token(READ_TAG, ring, control)
}

/// Decode the read ring's payload and control descriptors, in that order.
pub fn decode_read_token(token: &[u8]) -> Result<(RemoteRegion, RemoteRegion)> {
    decode_token(READ_TAG, token)
}

fn encode_token(tag: u8, ring: RemoteRegion, control: RemoteRegion) -> Result<[u8; TOKEN_SIZE]> {
    check_grants(tag, ring, control)?;
    let mut token = [0; TOKEN_SIZE];
    token[0] = tag;
    token[4..12].copy_from_slice(&ring.addr().to_le_bytes());
    token[12..16].copy_from_slice(&(ring.capacity() as u32).to_le_bytes());
    token[16..20].copy_from_slice(&ring.rkey().to_le_bytes());
    token[20..28].copy_from_slice(&control.addr().to_le_bytes());
    token[28..32].copy_from_slice(&control.rkey().to_le_bytes());
    Ok(token)
}

fn decode_token(tag: u8, token: &[u8]) -> Result<(RemoteRegion, RemoteRegion)> {
    if token.len() != TOKEN_SIZE || token[..4] != [tag, 0, 0, 0] {
        return Err(Error::ConnectionFault("invalid ring token length or tag"));
    }
    let ring = RemoteRegion::new(
        u64::from_le_bytes(token[4..12].try_into().unwrap()),
        u32::from_le_bytes(token[16..20].try_into().unwrap()),
        u32::from_le_bytes(token[12..16].try_into().unwrap()) as usize,
        RemoteAccess::Write,
    )?;
    let control = RemoteRegion::new(
        u64::from_le_bytes(token[20..28].try_into().unwrap()),
        u32::from_le_bytes(token[28..32].try_into().unwrap()),
        8,
        RemoteAccess::Read,
    )?;
    check_grants(tag, ring, control)?;
    Ok((ring, control))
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

    /// Raw byte offset. The remote WRITE completion supplies the byte count.
    pub fn immediate(self) -> u32 {
        self.offset as u32
    }

    pub(super) fn span(self, capacity: usize) -> usize {
        if self.len == 0 {
            capacity - self.offset
        } else {
            self.len
        }
    }
}
