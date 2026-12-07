use rustaxa_network::peers::SessionId;

use super::*;

#[test]
fn exact_capture_preserves_write_order_and_counts_failed_attempts() {
    let sink = BenchmarkSink::new(true);
    let mut writer = sink.writer();
    let node = NodeId::new([1; 64]);
    let peer = PeerRef::new(node, SessionId(1));
    let replacement = PeerRef::new(node, SessionId(2));
    let votes = PacketType::VotePacket;
    let transactions = PacketType::TransactionPacket;
    let first = [0xc2, 1, 2];
    let second = [0xc3, 0xc1, 3, 0xc0];

    sink.fail_next(peer.clone(), transactions);
    writer(&peer, votes, &first).unwrap();
    writer(&replacement, transactions, &second).unwrap();
    let error = writer(&peer, transactions, &first).unwrap_err();
    assert_eq!(error.to_string(), "injected benchmark writer failure");
    writer(&peer, transactions, &second).unwrap();

    let observed = sink.snapshot();
    let packets = observed.packets.unwrap();
    assert_eq!(packets.len(), 3);
    assert_eq!(packets[0].peer, peer);
    assert_eq!(packets[0].kind, votes);
    assert_eq!(packets[0].payload, first);
    assert_eq!(packets[1].peer, replacement);
    assert_eq!(packets[1].kind, transactions);
    assert_eq!(packets[1].payload, second);
    assert_eq!(packets[2].peer, peer);
    assert_eq!(packets[2].kind, transactions);
    assert_eq!(packets[2].payload, second);
    assert_eq!(observed.first_accepted_at, Some(packets[0].at));
    assert_eq!(observed.last_accepted_at, Some(packets[2].at));
    assert_eq!(
        observed.total,
        SinkCounts {
            accepted: 3,
            failed: 1,
            accepted_bytes: 11,
            failed_bytes: 3,
            transaction_members: 2,
            last_accepted_at: Some(packets[2].at),
        }
    );
    assert_eq!(
        observed.by_kind[&u8::from(transactions)],
        SinkCounts {
            accepted: 2,
            failed: 1,
            accepted_bytes: 8,
            failed_bytes: 3,
            transaction_members: 2,
            last_accepted_at: Some(packets[2].at),
        }
    );
    assert_eq!(
        observed.by_destination[&(node, peer.session.0)],
        SinkCounts {
            accepted: 2,
            failed: 1,
            accepted_bytes: 7,
            failed_bytes: 3,
            transaction_members: 1,
            last_accepted_at: Some(packets[2].at),
        }
    );
    assert_eq!(
        observed.by_destination[&(node, replacement.session.0)].failed,
        0
    );
    let counts = observed.by_destination_kind[&((node, peer.session.0), u8::from(transactions))];
    assert_eq!(
        (counts.accepted, counts.failed, counts.transaction_members),
        (1, 1, 1)
    );
}

#[test]
fn counter_mode_seals_and_resets_a_shared_window() {
    let sink = BenchmarkSink::new(false);
    let clone = sink.clone();
    let mut writer = sink.writer();
    let peer = PeerRef::new(NodeId::new([2; 64]), SessionId(1));
    let kind = PacketType::TransactionPacket;

    writer(&peer, kind, &[0xc0]).unwrap();
    clone.fail_next(peer.clone(), kind);
    let sealed = clone.seal();
    writer(&peer, kind, &[0xc1, 1]).unwrap();
    let observed = sink.snapshot();
    assert_eq!(observed.total, sealed.total);
    assert_eq!(observed.by_kind, sealed.by_kind);
    assert_eq!(observed.by_destination, sealed.by_destination);
    assert!(observed.packets.is_none());

    sink.reset();
    assert_eq!(sink.snapshot().total, SinkCounts::default());
    writer(&peer, kind, &[0xc1, 1]).unwrap();
    let observed = clone.snapshot();
    assert_eq!(observed.total.accepted, 1);
    assert_eq!(observed.total.accepted_bytes, 2);
    assert_eq!(observed.total.failed, 0);
    assert!(observed.packets.is_none());
}
