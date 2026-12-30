use crate::v3::{RecvEvent, RemoteAccess, RemoteRegion};
use crate::{Error, Result};

pub(super) const SGE_BYTES: usize = 16;
const SGL: u32 = 4 << 29;
const CTRL: u32 = 7 << 29;
pub(super) const MAX_DATA: usize = (1 << 29) - 1;

/// Empty WRITE_WITH_IMM controls. They consume receives, not DATA credits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    /// Request full connection closure.
    Disconnect,
    /// Signal that the connection is still alive without transferring data.
    Keepalive,
    /// Close the sender's write half while leaving the reverse direction open.
    Shutdown,
}

impl Control {
    /// Raw immediate bits for the v3 WRITE operation.
    pub fn immediate(self) -> u32 {
        let value = match self {
            Self::Disconnect => 0,
            Self::Keepalive => 1,
            Self::Shutdown => 2,
        };
        (CTRL | value).to_be()
    }
}

/// Wrapping DATA credit limit and indication of an accompanying receive descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Credit {
    pub(super) limit: u16,
    pub(super) descriptor: bool,
}

impl Credit {
    /// v61 promotes both counters to integers before adding them.
    pub(super) fn immediate(consumed: u16, window: u16) -> u32 {
        (SGL | (u32::from(consumed) + u32::from(window))).to_be()
    }
}

/// One ordered notification, validated against the receive completion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message {
    /// DATA notification carrying the number of bytes written.
    Data(usize),
    /// Credit update, optionally accompanied by a scatter-gather descriptor.
    Sgl(Credit),
    /// Zero-length WRITE carrying a connection control message.
    Control(Control),
}

impl Message {
    /// Decode the immediate word and validate the reported WRITE length against the message type.
    pub fn decode(event: RecvEvent) -> Result<Self> {
        let RecvEvent::RemoteWrite { len, imm } = event else {
            return Err(Error::ConnectionFault("expected rrsocket WRITE_WITH_IMM"));
        };
        let word = u32::from_be(imm);
        let value = word & MAX_DATA as u32;
        match (word & !(MAX_DATA as u32), len) {
            (0, n) if n != 0 && n == value as usize => Ok(Self::Data(n)),
            (SGL, 0 | SGE_BYTES) if value <= 2 * u32::from(u16::MAX) => Ok(Self::Sgl(Credit {
                limit: value as u16,
                descriptor: len == SGE_BYTES,
            })),
            (CTRL, 0) => match value {
                0 => Ok(Self::Control(Control::Disconnect)),
                1 => Ok(Self::Control(Control::Keepalive)),
                2 => Ok(Self::Control(Control::Shutdown)),
                _ => Err(Error::ConnectionFault("unknown rrsocket control")),
            },
            _ => Err(Error::ConnectionFault("invalid rrsocket opcode or length")),
        }
    }
}

pub(super) fn encode_sge(addr: u64, key: u32, length: u32, big: bool) -> [u8; SGE_BYTES] {
    let mut bytes = [0; SGE_BYTES];
    if big {
        bytes[..8].copy_from_slice(&addr.to_be_bytes());
        bytes[8..12].copy_from_slice(&key.to_be_bytes());
        bytes[12..].copy_from_slice(&length.to_be_bytes());
    } else {
        bytes[..8].copy_from_slice(&addr.to_le_bytes());
        bytes[8..12].copy_from_slice(&key.to_le_bytes());
        bytes[12..].copy_from_slice(&length.to_le_bytes());
    }
    bytes
}

pub(super) fn decode_sge(bytes: [u8; SGE_BYTES], big: bool) -> Result<RemoteRegion> {
    let addr = bytes[..8].try_into().unwrap();
    let key = bytes[8..12].try_into().unwrap();
    let length = bytes[12..].try_into().unwrap();
    let (addr, key, length) = if big {
        (
            u64::from_be_bytes(addr),
            u32::from_be_bytes(key),
            u32::from_be_bytes(length),
        )
    } else {
        (
            u64::from_le_bytes(addr),
            u32::from_le_bytes(key),
            u32::from_le_bytes(length),
        )
    };
    RemoteRegion::new(addr, key, length as usize, RemoteAccess::Write)
        .map_err(|_| Error::ConnectionFault("invalid rrsocket descriptor"))
}
