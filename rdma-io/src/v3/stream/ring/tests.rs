use super::*;
use crate::Error;
use crate::v3::{RecvEvent, RemoteAccess, RemoteRegion};

fn credit(count: u32) -> RecvEvent {
    RecvEvent::Message {
        len: 0,
        imm: Some(count),
    }
}

fn doorbell(offset: u32, len: usize) -> RecvEvent {
    RecvEvent::RemoteWrite { len, imm: offset }
}

#[test]
fn control_reads_select_feedback_and_ready_from_native_word_fixtures() {
    let credit = [0u32, u32::MAX].map(u32::to_ne_bytes).concat();
    let read = [0x10203u32, 0xffff_fffe, u32::MAX]
        .map(u32::to_ne_bytes)
        .concat();
    for (protocol, bytes) in [(RingProtocol::Credit, credit), (RingProtocol::Read, read)] {
        let (prefix, ready) = bytes.split_at(protocol.ready_offset());
        assert_eq!(ready, [0xff; 4]);
        if protocol == RingProtocol::Read {
            let feedback = ReadFeedback::decode(prefix).unwrap();
            assert_eq!((feedback.head, feedback.reposted), (0x10203, 0xffff_fffe));
            assert!(ReadFeedback::decode(&bytes).is_err());
        } else {
            assert!(ReadFeedback::decode(prefix).is_err());
        }
    }
}

#[test]
fn only_credit_rings_accept_drained() {
    for protocol in [RingProtocol::Credit, RingProtocol::Read] {
        assert!(matches!(protocol.decode_marker(&[1]), Ok(RingMarker::Fin)));
        assert!(protocol.decode_marker(&[]).is_err());
        assert!(protocol.decode_marker(&[1, 2]).is_err());
        assert!(protocol.decode_marker(&[3]).is_err());
    }
    assert!(matches!(
        RingProtocol::Credit.decode_marker(&[2]),
        Ok(RingMarker::Drained)
    ));
    assert!(RingProtocol::Read.decode_marker(&[2]).is_err());
}

#[test]
fn setup_tokens_match_independent_wire_fixtures() {
    let ring =
        RemoteRegion::new(0x0807060504030201, 0xddccbbaa, 131072, RemoteAccess::Write).unwrap();
    let control = RemoteRegion::new(0x1817161514131210, 0x44332211, 8, RemoteAccess::Read).unwrap();
    let credit = [
        5, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 2, 0, 0xaa, 0xbb, 0xcc, 0xdd, 0x10, 0x12, 0x13,
        0x14, 0x15, 0x16, 0x17, 0x18, 0x11, 0x22, 0x33, 0x44,
    ];
    let mut read = credit;
    read[..4].copy_from_slice(&[8, 0, 0, 1]);
    assert_eq!(encode_credit_token(ring, control).unwrap(), credit);
    assert_eq!(decode_credit_token(&credit).unwrap(), (ring, control));
    assert!(encode_read_token(ring, control, 256).is_err());
    let control =
        RemoteRegion::new(control.addr(), control.rkey(), 12, RemoteAccess::Read).unwrap();
    assert_eq!(encode_read_token(ring, control, 256).unwrap(), read);
    assert_eq!(decode_read_token(&read).unwrap(), (ring, control, 256));
    assert!(decode_credit_token(&read).is_err());
    assert!(decode_read_token(&credit).is_err());
    assert!(decode_credit_token(&credit[..20]).is_err());
    assert!(decode_read_token(&read[..31]).is_err());
    for tag in [1, 2, 3, 4, 6, 7] {
        let mut old = credit;
        old[0] = tag;
        assert!(decode_credit_token(&old).is_err());
        assert!(decode_read_token(&old).is_err());
    }
    for window in 0u16..3 {
        let mut malformed = read;
        malformed[2..4].copy_from_slice(&window.to_le_bytes());
        assert!(decode_read_token(&malformed).is_err());
        assert!(encode_read_token(ring, control, window).is_err());
    }
    for index in [1, 15, 20] {
        let mut malformed = read;
        malformed[index] += 1;
        assert!(decode_read_token(&malformed).is_err());
    }
    let mut overflow = credit;
    overflow[4..12].fill(0xff);
    assert!(decode_credit_token(&overflow).is_err());
    let mut overflow = read;
    overflow[20..28].copy_from_slice(&(u64::MAX - 7).to_le_bytes());
    assert!(decode_read_token(&overflow).is_err());
    let mut same_key = credit;
    same_key[28..32].copy_from_slice(&ring.rkey().to_le_bytes());
    assert!(decode_credit_token(&same_key).is_err());
    let mut overlap = read;
    overlap[20..28].copy_from_slice(&(ring.addr() - 5).to_le_bytes());
    assert!(decode_read_token(&overlap).is_err());
}

#[test]
fn ring_tokens_require_protocol_specific_control_size_and_preserve_the_read_ring_gap() {
    let ring = RemoteRegion::new(0x1000, 1, 1, RemoteAccess::Write).unwrap();
    let control = |len, access| RemoteRegion::new(0x2000, 2, len, access).unwrap();
    let valid = control(8, RemoteAccess::Read);
    let mut token = encode_credit_token(ring, valid).unwrap();
    assert_eq!(decode_credit_token(&token).unwrap(), (ring, valid));
    assert!(encode_read_token(ring, control(12, RemoteAccess::Read), 3).is_err());
    token[..4].copy_from_slice(&[8, 0, 3, 0]);
    assert!(decode_read_token(&token).is_err());
    for invalid in [
        control(4, RemoteAccess::Read),
        control(12, RemoteAccess::Read),
        control(8, RemoteAccess::ReadWrite),
    ] {
        assert!(encode_credit_token(ring, invalid).is_err());
    }
}

#[test]
fn maximal_credit_transfer_splits_at_the_record_length_limit() {
    let mut tx = CreditWindow::new(65536, 2).unwrap();
    let mut rx = ReceiveRing::credit(65536, 2).unwrap();
    for (requested, offset, len) in [(65536, 0, 65535), (1, 65535, 1)] {
        tx.try_write(requested, |write| {
            assert_eq!(write.immediate(), offset);
            assert_eq!(write.payload_len(), len);
            let id = rx.on_write(doorbell(offset, len))?;
            rx.reposted(id)
        })
        .unwrap();
    }
    assert!(matches!(
        tx.try_write(1, |_| unreachable!()),
        Err(Error::WouldBlock)
    ));
    assert!(rx.on_write(doorbell(0, 1)).is_err());
}

#[test]
fn default_rings_cross_64k_and_wrap_without_aliasing_offsets() {
    use crate::v3::stream::{CreditRingConfig, ReadRingConfig};

    let credit_config = CreditRingConfig::default();
    let read_config = ReadRingConfig::default();
    let mut credit_tx =
        CreditWindow::new(credit_config.ring_capacity, credit_config.send_window).unwrap();
    let mut read_tx = ReadWindow::new(
        read_config.ring_capacity,
        read_config.send_pipeline,
        read_config.min_free_threshold,
        read_config.recv_pipeline as u16,
    )
    .unwrap();
    let mut credit_rx =
        ReceiveRing::credit(credit_config.ring_capacity, credit_config.recv_window).unwrap();
    let mut read_rx = ReceiveRing::read(read_config.ring_capacity).unwrap();
    for i in 0..33 {
        let offset = (i % 32) * 4096;
        let deliver = |rx: &mut ReceiveRing, wr: RingWrite| {
            assert_eq!((wr.immediate(), wr.payload_len()), (offset, 4096));
            let id = rx.on_write(doorbell(wr.immediate(), wr.payload_len()))?;
            rx.reposted(id)?;
            assert!(rx.discard_record());
            Ok(())
        };
        credit_tx
            .try_write(credit_config.max_message_size, |wr| {
                deliver(&mut credit_rx, wr)
            })
            .unwrap();
        read_tx
            .try_write(read_config.max_message_size, 0, |wr| {
                deliver(&mut read_rx, wr)
            })
            .unwrap();
        if read_tx.needs_head_read() {
            read_tx.head_read_posted().unwrap();
            read_tx
                .on_feedback(u32::from_ne_bytes(read_rx.head_bytes()), read_rx.reposts())
                .unwrap();
        }
        if i == 31 {
            assert!(matches!(
                credit_tx.try_write(1, |_| unreachable!()),
                Err(Error::WouldBlock)
            ));
            credit_tx.on_credit(credit(credit_rx.credits())).unwrap();
        }
    }
}

#[test]
fn large_ring_rejects_oversized_data_and_padding_before_copy() {
    let mut rx = ReceiveRing::read(128 * 1024).unwrap();
    assert!(rx.on_write(doorbell(0, 65536)).is_err());
    rx.on_write(doorbell(0, 1)).unwrap();
    assert!(rx.on_write(doorbell(1, 0)).is_err());
    assert!(rx.on_write(doorbell(1, 65535)).is_ok());
    assert!(rx.on_write(doorbell(0, 1)).is_err());
    assert!(rx.on_write(doorbell(65536, 1)).is_ok());
}

#[test]
fn blocked_data_does_not_undo_or_resend_accepted_padding() {
    let mut tx = CreditWindow::new(16, 3).unwrap();
    tx.try_write(8, |_| Ok(())).unwrap();
    tx.try_write(4, |_| Ok(())).unwrap();
    tx.on_credit(credit(1)).unwrap();
    let mut posts = Vec::new();
    let result = tx.try_write(6, |wr| {
        posts.push((wr.immediate(), wr.payload_len()));
        if wr.payload_len() == 0 {
            Ok(())
        } else {
            Err(Error::WouldBlock)
        }
    });
    assert!(matches!(result, Err(Error::WouldBlock)));
    // The caller cancelled its six-byte write. A new payload starts at zero.
    tx.try_write(2, |wr| {
        posts.push((wr.immediate(), wr.payload_len()));
        Ok(())
    })
    .unwrap();
    assert_eq!(posts, [(12, 0), (0, 6), (0, 2)]);
    assert!(matches!(
        tx.try_write(1, |_| unreachable!()),
        Err(Error::WouldBlock)
    ));
    assert!(tx.on_credit(credit(5)).is_err());
    assert!(
        tx.on_credit(RecvEvent::Message {
            len: 1,
            imm: Some(2)
        })
        .is_err()
    );
    tx.on_credit(credit(4)).unwrap();
    tx.on_credit(credit(4)).unwrap();
    tx.try_write(1, |wr| {
        assert_eq!((wr.immediate(), wr.payload_len()), (2, 1));
        Ok(())
    })
    .unwrap();
}

#[test]
fn read_ring_coalesces_partial_records_only_after_a_successful_copy() {
    let mut rx = ReceiveRing::read(16).unwrap();
    let first = rx.on_write(doorbell(0, 4)).unwrap();
    for (offset, len) in [(4, 4), (8, 5)] {
        let id = rx.on_write(doorbell(offset, len)).unwrap();
        rx.reposted(id).unwrap();
    }
    rx.read_prefix(2, |_, _| Ok(())).unwrap();
    let failed = rx.read_prefix(8, |offset, n| {
        assert_eq!((offset, n), (2, 8));
        Err(Error::ConnectionFault("copy failed"))
    });
    assert!(failed.is_err());
    rx.read_prefix(8, |offset, n| {
        assert_eq!((offset, n), (2, 8));
        Ok(())
    })
    .unwrap();
    assert_eq!(rx.credits(), 0);
    assert_eq!(rx.reposts(), 2);
    rx.reposted(first).unwrap();
    assert_eq!(rx.reposts(), 3);
    assert_eq!(rx.head_bytes(), 8u32.to_ne_bytes());
    rx.read_prefix(16, |offset, n| {
        assert_eq!((offset, n), (10, 3));
        Ok(())
    })
    .unwrap();
    assert_eq!(rx.head_bytes(), 13u32.to_ne_bytes());
}

#[test]
fn coalesced_copy_stops_at_padding_or_exact_wrap() {
    for last in [3, 4] {
        let mut rx = ReceiveRing::read(16).unwrap();
        let first = rx.on_write(doorbell(0, 8)).unwrap();
        rx.reposted(first).unwrap();
        assert!(rx.discard_record());
        for (offset, len) in [(8, 4), (12, last)] {
            let id = rx.on_write(doorbell(offset, len)).unwrap();
            rx.reposted(id).unwrap();
        }
        if last == 3 {
            let pad = rx.on_write(doorbell(15, 0)).unwrap();
            rx.reposted(pad).unwrap();
        }
        let wrapped = rx.on_write(doorbell(0, 5)).unwrap();
        rx.reposted(wrapped).unwrap();
        rx.read_prefix(16, |offset, n| {
            assert_eq!((offset, n), (8, 4 + last));
            Ok(())
        })
        .unwrap();
        assert_eq!(rx.head_bytes(), 0u32.to_ne_bytes());
        rx.read_prefix(16, |offset, n| {
            assert_eq!((offset, n), (0, 5));
            Ok(())
        })
        .unwrap();
    }
}

#[test]
fn read_batch_is_bounded_for_both_rings() {
    for mut rx in [
        ReceiveRing::read(32).unwrap(),
        ReceiveRing::credit(32, 20).unwrap(),
    ] {
        for offset in 0..20 {
            let id = rx.on_write(doorbell(offset, 1)).unwrap();
            rx.reposted(id).unwrap();
        }
        let n = rx
            .read_into(&mut [0; 32], |_, dst| {
                dst.fill(1);
                Ok(())
            })
            .unwrap();
        assert_eq!(n, 16);
        assert_eq!(rx.credits(), 16);
    }
}

#[test]
fn coalesced_read_returns_only_complete_contiguous_credits() {
    let mut rx = ReceiveRing::credit(16, 3).unwrap();
    let first = rx.on_write(doorbell(0, 3)).unwrap();
    let second = rx.on_write(doorbell(3, 4)).unwrap();
    let third = rx.on_write(doorbell(7, 5)).unwrap();
    rx.reposted(second).unwrap();
    rx.reposted(third).unwrap();
    rx.read_prefix(9, |offset, n| {
        assert_eq!((offset, n), (0, 9));
        Ok(())
    })
    .unwrap();
    assert_eq!(rx.credits(), 0);
    rx.reposted(first).unwrap();
    assert_eq!(rx.credits(), 2);
    rx.read_prefix(16, |offset, n| {
        assert_eq!((offset, n), (9, 3));
        Ok(())
    })
    .unwrap();
    assert_eq!(rx.credits(), 3);
}

#[test]
fn copy_out_waits_for_last_byte_and_contiguous_reposts() {
    let mut rx = ReceiveRing::credit(16, 4).unwrap();
    let first = rx.on_write(doorbell(0, 12)).unwrap();
    let pad = rx.on_write(doorbell(12, 0)).unwrap();
    rx.reposted(pad).unwrap();
    assert!(rx.on_write(doorbell(0, 3)).is_err());
    let mut dst = [0; 16];
    assert_eq!(
        rx.read_into(&mut dst[..5], |offset, out| {
            assert_eq!(offset, 0);
            out.fill(1);
            Ok(())
        })
        .unwrap(),
        5
    );
    rx.reposted(first).unwrap();
    assert_eq!(rx.credits(), 0);
    assert!(
        rx.read_into(&mut dst, |_, _| Err(Error::ConnectionFault("copy failed")))
            .is_err()
    );
    assert_eq!(rx.credits(), 0);
    assert_eq!(
        rx.read_into(&mut dst[5..], |offset, out| {
            assert_eq!(offset, 5);
            out.fill(2);
            Ok(())
        })
        .unwrap(),
        7
    );
    assert_eq!(rx.credits(), 2);
    assert_eq!(rx.head_bytes(), 0u32.to_ne_bytes());
    assert!(rx.reposted(first).is_err());
    let last = rx.on_write(doorbell(0, 3)).unwrap();
    assert_eq!(
        rx.read_into(&mut dst[12..], |offset, out| {
            assert_eq!(offset, 0);
            out.fill(3);
            Ok(())
        })
        .unwrap(),
        3
    );
    assert_eq!(dst, [1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 0]);
    assert_eq!(rx.credits(), 2);
    rx.reposted(last).unwrap();
    assert_eq!(rx.credits(), 3);
    assert!(matches!(
        rx.read_into(&mut dst, |_, _| unreachable!()),
        Err(Error::WouldBlock)
    ));
}

#[test]
fn discard_partial_record_crosses_padding_but_waits_for_repost() {
    let mut rx = ReceiveRing::credit(16, 4).unwrap();
    let first = rx.on_write(doorbell(0, 8)).unwrap();
    rx.reposted(first).unwrap();
    assert!(rx.discard_record());

    let partial = rx.on_write(doorbell(8, 5)).unwrap();
    let pad = rx.on_write(doorbell(13, 0)).unwrap();
    let wrapped = rx.on_write(doorbell(0, 4)).unwrap();
    rx.reposted(pad).unwrap();
    rx.reposted(wrapped).unwrap();
    rx.read_prefix(2, |offset, len| {
        assert_eq!((offset, len), (8, 2));
        Ok(())
    })
    .unwrap();
    assert!(rx.discard_record());
    assert_eq!(rx.credits(), 1);
    assert_eq!(rx.head_bytes(), 8u32.to_ne_bytes());
    rx.reposted(partial).unwrap();
    assert_eq!(rx.credits(), 3);
    assert_eq!(rx.head_bytes(), 0u32.to_ne_bytes());
    assert!(rx.discard_record());
    assert!(!rx.discard_record());
    assert_eq!(rx.credits(), 4);
    assert_eq!(rx.head_bytes(), 4u32.to_ne_bytes());
}

#[test]
fn discard_preserves_read_ring_gap_and_exact_wrap() {
    let mut rx = ReceiveRing::read(8).unwrap();
    let first = rx.on_write(doorbell(0, 6)).unwrap();
    assert!(rx.discard_record());
    assert!(rx.on_write(doorbell(6, 2)).is_err());
    rx.reposted(first).unwrap();

    let last = rx.on_write(doorbell(6, 2)).unwrap();
    rx.reposted(last).unwrap();
    rx.read_prefix(1, |_, _| Ok(())).unwrap();
    assert!(rx.discard_record());
    assert_eq!(rx.head_bytes(), 0u32.to_ne_bytes());
    let next = rx.on_write(doorbell(0, 7)).unwrap();
    rx.reposted(next).unwrap();
    rx.read_prefix(7, |offset, len| {
        assert_eq!((offset, len), (0, 7));
        Ok(())
    })
    .unwrap();
    assert_eq!(rx.head_bytes(), 7u32.to_ne_bytes());
}

#[test]
fn rejects_malformed_or_overlapping_doorbells_before_copy() {
    let mut rx = ReceiveRing::read(8).unwrap();
    for bad in [
        credit(1),
        doorbell(0, 0),
        doorbell(0, 8),
        doorbell(u32::MAX, 1),
        doorbell(1, 2),
    ] {
        assert!(rx.on_write(bad).is_err());
    }
    let id = rx.on_write(doorbell(0, 5)).unwrap();
    rx.reposted(id).unwrap();
    assert!(rx.reposted(id).is_err());
    assert!(rx.on_write(doorbell(5, 4)).is_err());
    assert!(rx.on_write(doorbell(5, 0)).is_err());
    assert!(rx.on_write(doorbell(5, 2)).is_ok());
}

#[test]
fn pending_refresh_survives_a_write_but_only_a_posted_read_uses_pipeline_space() {
    let mut tx = ReadWindow::new(64, 4, 0, 8).unwrap();
    assert!(matches!(
        tx.try_write(1, 2, |_| unreachable!()),
        Err(Error::WouldBlock)
    ));
    // A rejected READ has no ticket. Another write can still use the slot.
    assert!(tx.needs_head_read());
    tx.try_write(1, 1, |_| Ok(())).unwrap();
    assert!(tx.needs_head_read());
    assert!(tx.on_feedback(1, 1).is_err());
    tx.head_read_posted().unwrap();
    assert!(matches!(
        tx.try_write(1, 1, |_| unreachable!()),
        Err(Error::WouldBlock)
    ));
    assert!(!tx.needs_head_read());
    tx.on_feedback(0, 0).unwrap();
    assert!(!tx.needs_head_read());
    tx.try_write(1, 1, |_| Ok(())).unwrap();
}

#[test]
fn read_refresh_overlaps_writes_and_requires_a_whole_prefix() {
    let mut tx = ReadWindow::new(16, 8, 1, 8).unwrap();
    tx.try_write(6, 0, |_| Ok(())).unwrap();
    assert!(tx.needs_head_read());
    tx.head_read_posted().unwrap();
    assert!(!tx.needs_head_read());
    tx.try_write(5, 1, |_| Ok(())).unwrap();
    assert!(tx.head_read_posted().is_err());
    assert!(tx.on_feedback(16, 1).is_err());
    assert!(tx.on_feedback(7, 1).is_err());
    tx.on_feedback(11, 0).unwrap();
    let mut words = Vec::new();
    tx.try_write(6, 0, |wr| {
        words.push((wr.immediate(), wr.payload_len()));
        Ok(())
    })
    .unwrap();
    assert_eq!(words, [(11, 0), (0, 6)]);
    tx.head_read_posted().unwrap();
    tx.on_feedback(6, 3).unwrap();
    // A full doorbell pipeline needs a heartbeat even with free bytes.
    assert!(matches!(
        tx.try_write(1, 6, |_| unreachable!()),
        Err(Error::WouldBlock)
    ));
    assert!(tx.needs_head_read());
    tx.head_read_posted().unwrap();
    tx.on_feedback(6, 3).unwrap();
    assert_eq!(tx.try_write(1, 0, |_| Ok(())).unwrap(), 1);
}

#[test]
fn reposts_restore_notifications_but_not_unread_bytes() {
    let mut tx = ReadWindow::new(17, 5, 0, 8).unwrap();
    for round in 1..=2 {
        for _ in 0..6 {
            assert!(!tx.needs_head_read());
            tx.try_write(1, 0, |_| Ok(())).unwrap();
        }
        assert!(tx.needs_head_read());
        tx.head_read_posted().unwrap();
        for _ in 0..2 {
            tx.try_write(1, 0, |_| Ok(())).unwrap();
            assert!(!tx.needs_head_read());
        }
        assert!(matches!(
            tx.try_write(1, 0, |_| unreachable!()),
            Err(Error::WouldBlock)
        ));
        tx.on_feedback(0, round * 8).unwrap();
    }
    assert!(matches!(
        tx.try_write(1, 0, |_| unreachable!()),
        Err(Error::WouldBlock)
    ));
    tx.head_read_posted().unwrap();
    tx.on_feedback(1, 16).unwrap();
    assert_eq!(tx.try_write(1, 0, |_| Ok(())).unwrap(), 1);
}

#[test]
fn read_notifications_require_reposts_and_count_accepted_padding() {
    let mut tx = ReadWindow::new(16, 3, 0, 3).unwrap();
    tx.try_write(11, 0, |_| Ok(())).unwrap();
    tx.head_read_posted().unwrap();
    tx.on_feedback(11, 1).unwrap();
    tx.try_write(1, 0, |_| Ok(())).unwrap();
    tx.try_write(2, 0, |_| Ok(())).unwrap();

    // One notification remains, but the wrapped write needs two.
    for (head, reposts) in [(11, 1), (12, 1), (12, 2)] {
        assert!(matches!(
            tx.try_write(3, 0, |_| unreachable!()),
            Err(Error::WouldBlock)
        ));
        assert!(tx.needs_head_read());
        tx.head_read_posted().unwrap();
        tx.on_feedback(head, reposts).unwrap();
    }
    let mut posted = Vec::new();
    let result = tx.try_write(3, 0, |wr| {
        posted.push((wr.immediate(), wr.payload_len()));
        if wr.payload_len() == 0 {
            Ok(())
        } else {
            Err(Error::WouldBlock)
        }
    });
    assert!(matches!(result, Err(Error::WouldBlock)));
    tx.try_write(3, 0, |wr| {
        posted.push((wr.immediate(), wr.payload_len()));
        Ok(())
    })
    .unwrap();
    assert_eq!(posted, [(14, 0), (0, 3), (0, 3)]);
    assert!(matches!(
        tx.try_write(1, 0, |_| unreachable!()),
        Err(Error::WouldBlock)
    ));
    tx.head_read_posted().unwrap();
    tx.on_feedback(0, 3).unwrap();
    assert_eq!(tx.try_write(1, 0, |_| Ok(())).unwrap(), 1);
}

#[test]
fn read_wrap_waits_for_bytes_and_preserves_the_gap() {
    let mut tx = ReadWindow::new(16, 8, 1, 8).unwrap();
    tx.try_write(12, 0, |_| Ok(())).unwrap();
    assert!(matches!(
        tx.try_write(6, 0, |_| unreachable!()),
        Err(Error::WouldBlock)
    ));
    tx.head_read_posted().unwrap();
    tx.on_feedback(12, 1).unwrap();
    // Even an empty ring cannot fit the whole requested write plus padding.
    let mut words = Vec::new();
    let n = tx
        .try_write(usize::MAX, 0, |wr| {
            words.push((wr.immediate(), wr.payload_len()));
            Ok(())
        })
        .unwrap();
    assert_eq!(n, 10);
    assert_eq!(words, [(12, 0), (0, 10)]);
    assert!(matches!(
        tx.try_write(1, 0, |_| unreachable!()),
        Err(Error::WouldBlock)
    ));
}

#[test]
fn credit_wrap_never_overlaps_a_live_byte() {
    for capacity in 1..=12 {
        for window in 1..=capacity {
            for start in 1..=capacity {
                for request in 1..=capacity {
                    let mut tx = CreditWindow::new(capacity, window).unwrap();
                    tx.try_write(start, |_| Ok(())).unwrap();
                    tx.on_credit(credit(1)).unwrap();
                    let mut live = vec![false; capacity];
                    let mut count = 0;
                    while tx
                        .try_write(request, |wr| {
                            let span = if wr.payload_len() == 0 {
                                capacity - wr.offset()
                            } else {
                                wr.payload_len()
                            };
                            for byte in &mut live[wr.offset()..wr.offset() + span] {
                                assert!(!*byte);
                                *byte = true;
                            }
                            count += 1;
                            assert!(count <= window);
                            Ok(())
                        })
                        .is_ok()
                    {}
                    assert!(count > 0);
                    tx.on_credit(credit(1 + count as u32)).unwrap();
                }
            }
        }
    }
}
