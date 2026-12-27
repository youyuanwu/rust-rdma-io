use super::*;
use crate::v3::RecvEvent;

fn region(addr: u64, key: u32, len: usize) -> RemoteRegion {
    RemoteRegion::new(addr, key, len, RemoteAccess::Write).unwrap()
}

fn peer(receive: RemoteRegion, window: u16) -> Peer {
    let table = region(0x1000, 0x11223344, 32);
    let header = encode_handshake(table, receive, window).unwrap();
    decode_handshake(&header.private_data).unwrap()
}

fn message(bytes: [u8; 4], len: usize) -> Result<Message> {
    Message::decode(RecvEvent::RemoteWrite {
        len,
        imm: u32::from_ne_bytes(bytes),
    })
}

fn apply(tx: &mut SendWindow, update: CreditWrite) -> Result<()> {
    let len = update.descriptor.map_or(0, |d| d.len());
    let Message::Sgl(credit) = message(update.immediate.to_ne_bytes(), len)? else {
        panic!("expected credit");
    };
    tx.on_credit(credit, |offset, dst| {
        assert_eq!(offset, update.offset);
        *dst = update.descriptor.unwrap();
        Ok(())
    })
}

#[test]
fn immediate_words_are_network_order_and_match_the_completion() {
    for (control, value) in [
        (Control::Disconnect, 0),
        (Control::Keepalive, 1),
        (Control::Shutdown, 2),
    ] {
        let bytes = [0xe0, 0, 0, value];
        assert_eq!(control.immediate().to_ne_bytes(), bytes);
        assert_eq!(message(bytes, 0).unwrap(), Message::Control(control));
        assert!(message(bytes, 1).is_err());
    }
    assert_eq!(message([0, 1, 0, 0], 65536).unwrap(), Message::Data(65536));
    let carry = [0x80, 1, 1, 0x7f];
    assert_eq!(Credit::immediate(0xffff, 384).to_ne_bytes(), carry);
    for len in [0, 16] {
        assert_eq!(
            message(carry, len).unwrap(),
            Message::Sgl(Credit {
                limit: 383,
                descriptor: len == 16
            })
        );
    }
    for (bytes, len) in [
        ([0; 4], 0),
        ([0, 0, 0, 7], 6),
        ([0x20, 0, 0, 1], 1),
        (carry, 15),
        ([0x80, 2, 0, 0], 0),
        ([0xc0, 0, 0, 1], 16),
        ([0xe0, 0, 0, 3], 0),
    ] {
        assert!(message(bytes, len).is_err());
    }
    assert!(
        Message::decode(RecvEvent::Message {
            len: 0,
            imm: Some(0)
        })
        .is_err()
    );
}

#[test]
fn initial_descriptor_uses_the_recipients_table_and_byte_order() {
    let receive = region(0x20000, 0x55667788, 131072);
    let mut other = peer(region(0x80000, 47, 4096), 7);
    other.table = region(0x9000, 123, 32);
    for (big, expected) in [
        (
            false,
            [0, 0, 3, 0, 0, 0, 0, 0, 0x88, 0x77, 0x66, 0x55, 0, 0, 1, 0],
        ),
        (
            true,
            [0, 0, 0, 0, 0, 3, 0, 0, 0x55, 0x66, 0x77, 0x88, 0, 1, 0, 0],
        ),
    ] {
        other.big_endian = big;
        let mut rx = ReceiveWindow::new(receive, 32, other).unwrap();
        let mut blocked = None;
        assert!(matches!(
            rx.try_update(|wr| {
                blocked = Some(wr);
                Err(Error::WouldBlock)
            }),
            Err(Error::WouldBlock)
        ));
        assert!(
            rx.try_update(|wr| {
                assert_eq!(Some(wr), blocked);
                assert_eq!(
                    wr.table.checked_addr(wr.offset, 16, RemoteAccess::Write)?,
                    0x9010
                );
                assert_eq!(wr.table.rkey(), 123);
                assert_eq!(wr.immediate.to_ne_bytes(), [0x80, 0, 0, 32]);
                assert_eq!(wr.descriptor, Some(expected));
                assert_eq!(
                    wire::decode_sge(expected, big)?,
                    region(0x30000, 0x55667788, 65536)
                );
                Ok(())
            })
            .unwrap()
        );
        assert!(!rx.try_update(|_| unreachable!()).unwrap());
    }
}

#[test]
fn ramp_restarts_per_call_and_honors_a_short_grant_tail() {
    let receive = region(0x20000, 11, 131072);
    let remote = peer(receive, 32);
    let mut tx = SendWindow::new(remote, 131072, 16).unwrap();
    let mut rx = ReceiveWindow::new(receive, 32, remote).unwrap();
    let mut sizes = Vec::new();
    let mut send = |wr: DataWrite| {
        assert_eq!(wr.remote, remote.first_half);
        assert_eq!(wr.offset, wr.source.start);
        assert_eq!(
            wr.immediate().to_ne_bytes(),
            (wr.source.len() as u32).to_be_bytes()
        );
        sizes.push(wr.source.len());
        Ok(())
    };
    assert_eq!(tx.try_write(65536, &mut send).unwrap(), 65536);
    assert_eq!(sizes, [2048, 4096, 8192, 16384, 32768, 2048]);
    tx.completed().unwrap();
    assert!(matches!(
        tx.try_write(1, |_| unreachable!()).unwrap_err().error,
        Error::WouldBlock
    ));
    rx.try_update(|wr| apply(&mut tx, wr)).unwrap();
    let mut lengths = Vec::new();
    tx.try_write(65535, |wr| {
        assert_eq!(wr.remote.addr(), 0x30000);
        lengths.push(wr.source.len());
        Ok(())
    })
    .unwrap();
    assert_eq!(lengths, [2048, 4096, 8192, 16384, 32768, 2047]);
    assert_eq!(
        tx.try_write(100, |wr| {
            assert_eq!((wr.offset, wr.source), (65535, 0..1));
            Ok(())
        })
        .unwrap(),
        1
    );
}

#[test]
fn failed_posts_do_not_charge_unaccepted_bytes_or_replay_a_prefix() {
    let mut tx = SendWindow::new(peer(region(0x20000, 11, 131072), 8), 8192, 4).unwrap();
    assert_eq!(
        tx.try_write(6000, |wr| {
            if wr.offset == 0 {
                Ok(())
            } else {
                Err(Error::WouldBlock)
            }
        })
        .unwrap(),
        2048
    );
    let err = tx
        .try_write(3952, |wr| {
            if wr.source.start == 0 {
                assert_eq!(wr.source, 0..2048);
                assert_eq!(wr.offset, 2048);
                assert_eq!(wr.local, [2048..4096, 0..0]);
                Ok(())
            } else {
                Err(Error::ConnectionFault("uncertain post"))
            }
        })
        .unwrap_err();
    assert_eq!(err.accepted, 2048);
    assert!(matches!(
        err.error,
        Error::ConnectionFault("uncertain post")
    ));
    assert!(tx.try_write(1904, |_| unreachable!()).is_err());
    tx.completed().unwrap();
    tx.completed().unwrap();
    assert!(tx.completed().is_err());
}

#[test]
fn large_grant_reaches_but_never_exceeds_the_transfer_cap() {
    let receive = region(0x20000, 11, 524288);
    let remote = peer(receive, 16);
    let mut tx = SendWindow::new(remote, 262144, 16).unwrap();
    let mut rx = ReceiveWindow::new(receive, 16, remote).unwrap();
    let mut lengths = Vec::new();
    let n = tx
        .try_write(262144, |wr| {
            let Message::Data(len) = message(wr.immediate().to_ne_bytes(), wr.source.len())? else {
                panic!("expected DATA");
            };
            let id = rx.on_data(len)?;
            rx.reposted(id)?;
            lengths.push(len);
            Ok(())
        })
        .unwrap();
    assert_eq!(n, 262144);
    assert_eq!(
        lengths,
        [2048, 4096, 8192, 16384, 32768, 65536, 65536, 65536, 2048]
    );
    assert_eq!(rx.read_prefix(n, |_, _| Ok(())).unwrap(), n);
}

#[test]
fn local_storage_and_sq_retire_independently_of_remote_credits() {
    let mut tx = SendWindow::new(peer(region(0x20000, 11, 131072), 8), 4096, 2).unwrap();
    assert_eq!(tx.try_write(3000, |_| Ok(())).unwrap(), 3000);
    tx.completed().unwrap();
    assert_eq!(
        tx.try_write(4096, |wr| {
            assert_eq!(wr.local, [3000..4096, 0..952]);
            assert_eq!(wr.offset, 3000);
            Ok(())
        })
        .unwrap(),
        2048
    );
    tx.completed().unwrap();
    assert_eq!(tx.try_write(4096, |_| Ok(())).unwrap(), 2048);
    assert!(tx.try_write(1, |_| unreachable!()).is_err());
}

#[test]
fn patterned_transfer_preserves_bytes_across_independent_local_and_remote_wraps() {
    let receive = region(0x20000, 11, 8194);
    let mut ring = vec![0; receive.capacity()];
    let mut local = vec![0; 5000];
    let mut tx = SendWindow::new(peer(receive, 5), local.len(), 3).unwrap();
    let mut rx = ReceiveWindow::new(receive, 5, peer(region(0x50000, 13, 4096), 9)).unwrap();
    let input: Vec<_> = (0..131073).map(|n| (n % 251) as u8).collect();
    let (mut sent, mut read) = (0, 0);
    while read != input.len() {
        while rx.try_update(|wr| apply(&mut tx, wr)).unwrap() {}
        let mut posted = 0;
        let result = tx.try_write(input.len() - sent, |wr| {
            let start = (wr.remote.addr() - receive.addr()) as usize + wr.offset;
            let mut copied = 0;
            for range in wr.local {
                let n = range.len();
                let from = sent + wr.source.start + copied;
                local[range.clone()].copy_from_slice(&input[from..from + n]);
                ring[start + copied..start + copied + n].copy_from_slice(&local[range]);
                copied += n;
            }
            assert_eq!(copied, wr.source.len());
            let id = rx.on_data(copied)?;
            rx.reposted(id)?;
            posted += 1;
            Ok(())
        });
        match result {
            Ok(n) => sent += n,
            Err(WriteError {
                accepted: 0,
                error: Error::WouldBlock,
            }) => {}
            Err(error) => panic!("{error:?}"),
        }
        for _ in 0..posted {
            tx.completed().unwrap();
        }
        read += rx
            .read_prefix(1237, |offset, len| {
                assert_eq!(&ring[offset..offset + len], &input[read..read + len]);
                Ok(())
            })
            .unwrap();
    }
    assert_eq!(sent, input.len());
}

#[test]
fn receiver_waits_for_consumption_and_contiguous_reposts() {
    let receive = region(0x20000, 23, 16);
    let mut rx = ReceiveWindow::new(receive, 4, peer(receive, 13)).unwrap();
    rx.try_update(|_| Ok(())).unwrap();
    let first = rx.on_data(3).unwrap();
    let second = rx.on_data(4).unwrap();
    rx.reposted(second).unwrap();
    assert!(rx.on_data(2).is_err());
    assert!(rx.read_prefix(7, |_, _| Err(Error::WouldBlock)).is_err());
    assert_eq!(
        rx.read_prefix(6, |offset, n| {
            assert_eq!((offset, n), (0, 6));
            Ok(())
        })
        .unwrap(),
        6
    );
    assert!(!rx.try_update(|_| unreachable!()).unwrap());
    rx.read_prefix(1, |_, _| Ok(())).unwrap();
    assert!(!rx.try_update(|_| unreachable!()).unwrap());
    rx.reposted(first).unwrap();
    assert!(rx.reposted(second).is_err());
    assert!(
        rx.try_update(|wr| {
            assert_eq!(wr.immediate.to_ne_bytes(), [0x80, 0, 0, 6]);
            assert_eq!(wr.descriptor, None);
            Ok(())
        })
        .unwrap()
    );
    let tail = rx.on_data(1).unwrap();
    rx.reposted(tail).unwrap();
    rx.read_prefix(1, |_, _| Ok(())).unwrap();
    assert!(
        rx.try_update(|wr| {
            assert_eq!(wr.immediate.to_ne_bytes(), [0x80, 0, 0, 7]);
            assert_eq!(wr.offset, 0);
            assert!(wr.descriptor.is_some());
            Ok(())
        })
        .unwrap()
    );
}

#[test]
fn reads_during_credit_post_do_not_get_advertised_early() {
    let receive = region(0x20000, 11, 32);
    let mut rx = ReceiveWindow::new(receive, 2, peer(receive, 9)).unwrap();
    let (initial, consumed) = rx.next_update().unwrap();
    let record = rx.on_data(8).unwrap();
    rx.reposted(record).unwrap();
    rx.read_prefix(8, |_, _| Ok(())).unwrap();
    rx.commit_update(initial, consumed);
    assert_eq!(initial.immediate.to_ne_bytes(), [0x80, 0, 0, 2]);
    let (pending, _) = rx.next_update().unwrap();
    assert_eq!(pending.immediate.to_ne_bytes(), [0x80, 0, 0, 3]);
    assert!(pending.descriptor.is_none());
}

#[test]
fn one_credit_progresses_across_sequence_and_buffer_wraps() {
    let receive = region(0x20000, 23, 34);
    let remote = peer(receive, 1);
    let mut tx = SendWindow::new(remote, 4096, 2).unwrap();
    let mut rx = ReceiveWindow::new(receive, 1, remote).unwrap();
    assert!(rx.try_update(|wr| apply(&mut tx, wr)).unwrap());
    for i in 0..65539 {
        let mut id = None;
        assert_eq!(
            tx.try_write(1, |wr| {
                assert_eq!(wr.remote.addr() + wr.offset as u64, 0x20000 + i % 34);
                id = Some(rx.on_data(wr.source.len())?);
                Ok(())
            })
            .unwrap(),
            1
        );
        tx.completed().unwrap();
        assert!(matches!(
            tx.try_write(1, |_| unreachable!()).unwrap_err().error,
            Error::WouldBlock
        ));
        rx.reposted(id.unwrap()).unwrap();
        rx.read_prefix(1, |offset, n| {
            assert_eq!((offset, n), ((i % 34) as usize, 1));
            Ok(())
        })
        .unwrap();
        assert!(rx.on_data(1).is_err());
        assert!(
            rx.try_update(|wr| {
                if i == 65534 {
                    assert_eq!(wr.immediate.to_ne_bytes(), [0x80, 1, 0, 0]);
                }
                apply(&mut tx, wr)
            })
            .unwrap()
        );
    }
}

#[test]
fn invalid_grants_do_not_advance_credits_or_rotate_slots() {
    let mut tx = SendWindow::new(peer(region(0x20000, 11, 8), 1), 8192, 4).unwrap();
    assert_eq!(tx.try_write(3, |_| Ok(())).unwrap(), 3);
    let mut credit = Credit {
        limit: 3,
        descriptor: true,
    };
    assert!(tx.on_credit(credit, |_, _| unreachable!()).is_err());
    credit.limit = 2;
    assert!(
        tx.on_credit(credit, |_, bytes| {
            *bytes = [0xff; 16];
            Ok(())
        })
        .is_err()
    );
    assert!(tx.try_write(1, |_| unreachable!()).is_err());
    tx.on_credit(credit, |offset, bytes| {
        assert_eq!(offset, 16);
        *bytes = wire::encode_sge(0x20004, 11, 4, cfg!(target_endian = "big"));
        Ok(())
    })
    .unwrap();
    assert!(tx.on_credit(credit, |_, _| unreachable!()).is_err());
    assert_eq!(
        tx.try_write(2, |wr| {
            assert_eq!(wr.offset, 3);
            Ok(())
        })
        .unwrap(),
        1
    );
}
