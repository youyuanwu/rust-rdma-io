//! `rrsocket` (Rust rsocket): rsocket v1 wire formats and flow control.
//! Drive [`RrsocketDriver`] alongside the stream and the core RDMA driver.
//! Only `WouldBlock` is retryable. A protocol or posting fault requires teardown.
#![forbid(unsafe_code)]

mod live;
mod receive;
mod send;
mod wire;

pub use live::{RrsocketConfig, RrsocketDriver, RrsocketStream};
pub use receive::{CreditWrite, ReceiveWindow, RecordId};
pub use send::{DataWrite, SendWindow, WriteError};
pub use wire::{Control, Credit, Message};

use crate::cm::ConnParam;
use crate::v3::{CmHandshake, RemoteAccess, RemoteRegion};
use crate::{Error, Result};

const HEADER_SIZE: usize = 40;
const NET: u8 = 1;
const IOMAP: u8 = 2;
const SLOTS: u32 = 2;
const TABLE_BYTES: usize = SLOTS as usize * wire::SGE_BYTES;

/// Initial grants for outbound WRITEs. Later SGL updates use the peer's
/// byte order, unlike the big-endian CM header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Peer {
    /// Initial number of DATA notifications permitted by the peer.
    pub credits: u16,
    /// Whether the peer expects scatter-gather descriptors in big-endian order.
    pub big_endian: bool,
    /// Remote table to which updated receive descriptors are written.
    pub table: RemoteRegion,
    /// First writable half of the peer's receive buffer, advertised during setup.
    pub first_half: RemoteRegion,
}

fn receive_half(receive: RemoteRegion, credits: u16) -> Result<u32> {
    if credits == 0
        || receive.access() != RemoteAccess::Write
        || !receive.capacity().is_multiple_of(2)
    {
        return Err(Error::InvalidArg(
            "invalid rrsocket receive buffer or credits".into(),
        ));
    }
    u32::try_from(receive.capacity() / 2)
        .map_err(|_| Error::InvalidArg("rrsocket receive half exceeds u32".into()))
}

/// Build a CM request or response from two prepared remote-write grants.
/// Pass the entire receive buffer; only its first half is advertised.
pub fn encode_handshake(
    table: RemoteRegion,
    receive: RemoteRegion,
    credits: u16,
) -> Result<CmHandshake> {
    let half = receive_half(receive, credits)?;
    if table.access() != RemoteAccess::Write
        || table.capacity() != TABLE_BYTES
        || table.rkey() == receive.rkey()
        || (table.addr() < receive.addr() + receive.capacity() as u64
            && receive.addr() < table.addr() + TABLE_BYTES as u64)
    {
        return Err(Error::InvalidArg(
            "invalid rrsocket grants or credits".into(),
        ));
    }
    let mut data = vec![0; HEADER_SIZE];
    data[0] = 1;
    data[1] = IOMAP | if cfg!(target_endian = "big") { NET } else { 0 };
    data[2..4].copy_from_slice(&credits.to_be_bytes());
    data[8..24].copy_from_slice(&wire::encode_sge(table.addr(), table.rkey(), SLOTS, true));
    data[24..40].copy_from_slice(&wire::encode_sge(
        receive.addr(),
        receive.rkey(),
        half,
        true,
    ));
    Ok(CmHandshake {
        params: ConnParam {
            responder_resources: 0,
            initiator_depth: 0,
            ..Default::default()
        },
        flow_control: true,
        private_data: data,
    })
}

/// Decode the peer's CM prefix. Ignore transport padding and never use
/// the optional IOMAP area beyond the two descriptor slots.
pub fn decode_handshake(data: &[u8]) -> Result<Peer> {
    if data.len() < HEADER_SIZE
        || data[0] != 1
        || data[1] & !(NET | IOMAP) != 0
        || data[4..7] != [0; 3]
        || data[20..24] != SLOTS.to_be_bytes()
    {
        return Err(Error::ConnectionFault("invalid rrsocket CM header"));
    }
    let credits = u16::from_be_bytes(data[2..4].try_into().unwrap());
    if credits == 0 {
        return Err(Error::ConnectionFault("zero rrsocket credit window"));
    }
    // Only the CM table entry encodes a slot count instead of a byte length.
    let table = RemoteRegion::new(
        u64::from_be_bytes(data[8..16].try_into().unwrap()),
        u32::from_be_bytes(data[16..20].try_into().unwrap()),
        TABLE_BYTES,
        RemoteAccess::Write,
    )
    .map_err(|_| Error::ConnectionFault("invalid rrsocket descriptor table"))?;
    Ok(Peer {
        credits,
        big_endian: data[1] & NET != 0,
        table,
        first_half: wire::decode_sge(data[24..40].try_into().unwrap(), true)?,
    })
}

#[cfg(test)]
mod protocol_tests;

#[cfg(test)]
mod tests {
    use super::*;

    // Independent little-endian host fixture from rdma-core v61.
    const HEADER: [u8; 40] = [
        1, 2, 1, 128, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10, 0, 0x11, 0x22, 0x33, 0x44, 0, 0, 0, 2, 0,
        0, 0, 0, 0, 2, 0, 0, 0x55, 0x66, 0x77, 0x88, 0, 1, 0, 0,
    ];

    #[test]
    fn cm_header_uses_entry_count_and_first_half_bytes() {
        let table = RemoteRegion::new(0x1000, 0x11223344, 32, RemoteAccess::Write).unwrap();
        let receive = RemoteRegion::new(0x20000, 0x55667788, 131072, RemoteAccess::Write).unwrap();
        let local = encode_handshake(table, receive, 384).unwrap();
        let mut expected = HEADER;
        if cfg!(target_endian = "big") {
            expected[1] = 3;
        }
        assert_eq!(local.private_data, expected);
        let mut padded = HEADER.to_vec();
        padded.resize(56, 0);
        let peer = decode_handshake(&padded).unwrap();
        assert!(!peer.big_endian);
        assert_eq!(peer.credits, 384);
        assert_eq!(peer.table, table);
        assert_eq!(
            peer.first_half,
            RemoteRegion::new(0x20000, 0x55667788, 65536, RemoteAccess::Write).unwrap()
        );
        padded[1] = 3;
        padded[7] = 8;
        assert!(decode_handshake(&padded).unwrap().big_endian);
    }

    #[test]
    fn malformed_cm_grants_are_rejected() {
        for n in 0..HEADER.len() {
            assert!(decode_handshake(&HEADER[..n]).is_err());
        }
        for (range, byte) in [
            (0..1, 2),
            (1..2, 4),
            (2..4, 0),
            (4..5, 1),
            (23..24, 32),
            (36..40, 0),
            (8..16, 0xff),
            (24..32, 0xff),
        ] {
            let mut bad = HEADER;
            bad[range].fill(byte);
            assert!(matches!(
                decode_handshake(&bad),
                Err(Error::ConnectionFault(_))
            ));
        }
    }
}
