use super::CONTROL_WORDS;
use crate::v3::{RemoteAccess, RemoteRegion};
use crate::{Error, Result};

pub(super) fn check_capacity(capacity: usize) -> Result<()> {
    if capacity <= 1 || capacity > super::MAX_RING_CAPACITY {
        return Err(Error::InvalidArg("invalid ring capacity".into()));
    }
    Ok(())
}

const READ_TAG: u8 = 8;
const CONTROL_SIZE: usize = CONTROL_WORDS * size_of::<u32>();
/// Encoded read-ring setup token length in bytes.
pub const TOKEN_SIZE: usize = 32;

fn check_grants(ring: RemoteRegion, control: RemoteRegion) -> Result<()> {
    check_capacity(ring.capacity())?;
    if ring.access() != RemoteAccess::Write {
        return Err(Error::InvalidArg("expected a write-only ring grant".into()));
    }
    if control.capacity() != CONTROL_SIZE
        || control.access() != RemoteAccess::Read
        || !control.addr().is_multiple_of(4)
        || control.rkey() == ring.rkey()
        || (control.addr() < ring.addr() + ring.capacity() as u64
            && ring.addr() < control.addr() + control.capacity() as u64)
    {
        return Err(Error::InvalidArg(
            "invalid separate read-only ring control region".into(),
        ));
    }
    Ok(())
}

/// Advertise the local notification window, excluding the token and FIN.
pub fn encode_read_token(
    ring: RemoteRegion,
    control: RemoteRegion,
    window: u16,
) -> Result<[u8; TOKEN_SIZE]> {
    if window < 3 {
        return Err(Error::InvalidArg("invalid read-ring window".into()));
    }
    check_grants(ring, control)?;
    let mut token = [0; TOKEN_SIZE];
    token[0] = READ_TAG;
    token[2..4].copy_from_slice(&window.to_le_bytes());
    token[4..12].copy_from_slice(&ring.addr().to_le_bytes());
    token[12..16].copy_from_slice(&(ring.capacity() as u32).to_le_bytes());
    token[16..20].copy_from_slice(&ring.rkey().to_le_bytes());
    token[20..28].copy_from_slice(&control.addr().to_le_bytes());
    token[28..32].copy_from_slice(&control.rkey().to_le_bytes());
    Ok(token)
}

/// Decode the peer's payload and control descriptors and notification window.
pub fn decode_read_token(token: &[u8]) -> Result<(RemoteRegion, RemoteRegion, u16)> {
    if token.len() != TOKEN_SIZE || token[..2] != [READ_TAG, 0] {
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
        CONTROL_SIZE,
        RemoteAccess::Read,
    )?;
    check_grants(ring, control)?;
    let window = u16::from_le_bytes(token[2..4].try_into().unwrap());
    if window < 3 {
        return Err(Error::ConnectionFault("invalid read-ring window"));
    }
    Ok((ring, control, window))
}

/// One WRITE_WITH_IMM. An empty payload skips the suffix before wrap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RingWrite {
    pub(super) offset: usize,
    pub(super) len: usize,
}

impl RingWrite {
    /// Starting byte offset in the peer's ring.
    pub fn offset(self) -> usize {
        self.offset
    }

    /// Bytes written, or zero for a notification that skips the ring tail.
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
