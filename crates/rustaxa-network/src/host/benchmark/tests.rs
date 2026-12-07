use super::*;
use BenchmarkAdmission::{Ignored, Queued, Rejected};
use PacketType::*;

fn empty_list() -> Bytes {
    Bytes::from_static(&[0xc0])
}

fn node(id: u8) -> NodeId {
    NodeId::new([id; 64])
}

fn host() -> SocketHost {
    SocketHost::bind_benchmark(4, Box::new(|_, _, _| Ok(()))).unwrap()
}

fn open(host: &mut SocketHost, node: NodeId) -> BenchmarkIngress {
    let ingress = host.add_benchmark_peer(node).unwrap();
    let Some(HostEvent::Open(peer, info)) = host.try_poll_ready(true).unwrap() else {
        panic!("expected peer open");
    };
    assert_eq!(&peer, ingress.peer());
    assert_eq!(info.peer, node);
    assert_eq!(info.version, TarcapVersion::V6);
    ingress
}

fn take_packet(host: &mut SocketHost) -> NetworkEvent {
    let Some(HostEvent::Packet(packet)) = host.try_poll_ready(true).unwrap() else {
        panic!("expected queued packet");
    };
    packet
}

fn connect_ready(host: &mut SocketHost, node: NodeId) -> BenchmarkIngress {
    let ingress = open(host, node);
    assert_eq!(ingress.submit(StatusPacket, empty_list()), Queued);
    finish_status(host, &ingress);
    ingress
}

fn finish_status(host: &mut SocketHost, ingress: &BenchmarkIngress) {
    let status = take_packet(host);
    assert_eq!(status.source().peer, *ingress.peer());
    status
        .dispatch(
            |source| host.accepts(source),
            |source, payload| {
                assert_eq!(payload, [0xc0]);
                host.mark_ready(&source.peer).unwrap();
            },
        )
        .unwrap()
        .expect("initial status accepted");
}

fn assert_close(host: &mut SocketHost, ingress: &BenchmarkIngress, expected_malicious: bool) {
    let Some(HostEvent::Close { peer, malicious }) = host.try_poll_ready(true).unwrap() else {
        panic!("expected peer close");
    };
    assert_eq!(&peer, ingress.peer());
    assert_eq!(malicious, expected_malicious);
}

#[test]
fn status_and_exact_session_gate_admission_and_dispatch() {
    let mut host = host();
    assert!(host.is_benchmark());
    assert!(!host.dial(node(1), host.address()).unwrap());
    let unready = open(&mut host, node(1));
    assert_eq!(unready.submit(HighPriorityPackets, empty_list()), Ignored);
    assert_eq!(
        unready.submit(TransactionPacket, empty_list()),
        Rejected(PacketOutcome::ReaderSession)
    );
    assert_close(&mut host, &unready, false);
    assert_eq!(host.benchmark_retained_bytes(), 0);

    let original = open(&mut host, node(1));
    assert_eq!(original.submit(StatusPacket, empty_list()), Queued);
    for kind in [TransactionPacket, StatusPacket] {
        assert_eq!(
            original.submit(kind, empty_list()),
            Rejected(PacketOutcome::ReaderSession)
        );
    }
    assert!(host.is_live(original.peer()));
    assert_eq!(host.queued_packets(), 1);
    finish_status(&mut host, &original);
    assert!(host.add_benchmark_peer(node(1)).is_err());
    assert_ne!(unready.peer().session, original.peer().session);
    assert_eq!(
        original.submit(PbftBlocksBundlePacket, empty_list()),
        Queued
    );
    assert!(host.try_poll_ready(false).unwrap().is_none());
    let held = take_packet(&mut host);
    assert_eq!(original.submit(TransactionPacket, empty_list()), Queued);
    host.disconnect(original.peer(), 0x10);
    assert_close(&mut host, &original, false);

    let replacement = open(&mut host, node(1));
    assert_ne!(original.peer().session, replacement.peer().session);
    assert_eq!(
        original.submit(StatusPacket, empty_list()),
        Rejected(PacketOutcome::ReaderSession)
    );
    assert!(host.mark_ready(original.peer()).is_err());
    assert_eq!(host.benchmark_retained_bytes(), 2);
    let Some(HostEvent::Packet(stale)) = host.try_poll_filtered(false, |_| false).unwrap() else {
        panic!("expected stale packet to bypass dispatch filter");
    };
    for packet in [held, stale] {
        assert_eq!(
            packet.dispatch(
                |source| host.accepts(source),
                |_, _| panic!("stale payload borrowed"),
            ),
            Ok(None::<()>)
        );
    }
    assert_eq!(host.benchmark_retained_bytes(), 0);
}

#[test]
fn priority_fairness_and_deep_sync_use_the_native_queue() {
    let mut host = host();
    let peer = connect_ready(&mut host, node(1));
    host.set_deep_sync(true);
    assert_eq!(
        peer.submit(TransactionPacket, empty_list()),
        Rejected(PacketOutcome::ReaderDeepSync)
    );
    assert_eq!(peer.submit(StatusPacket, empty_list()), Queued);
    drop(take_packet(&mut host));
    host.set_deep_sync(false);
    assert!(host.try_poll_ready(true).unwrap().is_none());

    for _ in 0..5 {
        for kind in [StatusPacket, TransactionPacket, VotePacket] {
            assert_eq!(peer.submit(kind, empty_list()), Queued);
        }
    }
    let actual = (0..15)
        .map(|_| take_packet(&mut host).source().packet_type)
        .collect::<Vec<_>>();
    assert_eq!(
        actual,
        [
            VotePacket,
            VotePacket,
            VotePacket,
            VotePacket,
            TransactionPacket,
            TransactionPacket,
            TransactionPacket,
            TransactionPacket,
            StatusPacket,
            StatusPacket,
            StatusPacket,
            VotePacket,
            TransactionPacket,
            StatusPacket,
            StatusPacket,
        ],
    );
    assert_eq!(host.benchmark_retained_bytes(), 0);
}

#[test]
fn queue_slot_pressure_includes_dequeued_leases_and_releases_every_slot() {
    let mut host = host();
    let producer = connect_ready(&mut host, node(1));
    let other = connect_ready(&mut host, node(2));
    let mut leases = Vec::new();
    for _ in 0..128 {
        assert_eq!(producer.submit(TransactionPacket, empty_list()), Queued);
        leases.push(take_packet(&mut host));
    }
    assert_eq!(host.queued_packets(), 0);
    assert_eq!(host.benchmark_retained_bytes(), 128);
    assert_eq!(host.benchmark_retained_slots(), 128);
    assert_eq!(
        producer.submit(TransactionPacket, empty_list()),
        Rejected(PacketOutcome::QueueRejected)
    );
    assert_close(&mut host, &producer, false);
    drop(leases);
    assert_eq!(host.benchmark_retained_slots(), 0);
    assert_eq!(other.submit(TransactionPacket, empty_list()), Queued);
    assert_eq!(host.benchmark_retained_bytes(), 1);
    drop(take_packet(&mut host));
    assert_eq!(host.benchmark_retained_bytes(), 0);
    assert_eq!(host.benchmark_retained_slots(), 0);
}

fn control_bytes(size: usize) -> Bytes {
    let length = (size - 4).to_be_bytes();
    let mut payload = vec![0; size];
    payload[0] = 0xba;
    payload[1..4].copy_from_slice(&length[length.len() - 3..]);
    Bytes::from(payload)
}

#[test]
fn queue_bytes_and_fixed_control_size_have_distinct_outcomes() {
    let mut host = host();
    let producer = connect_ready(&mut host, node(1));
    let excess = connect_ready(&mut host, node(2));
    let oversized = connect_ready(&mut host, node(3));
    assert_eq!(
        producer.submit(StatusPacket, control_bytes(queue::CONTROL_BYTES)),
        Queued
    );
    let held = take_packet(&mut host);
    assert_eq!(host.benchmark_retained_bytes(), queue::CONTROL_BYTES);
    assert_eq!(
        excess.submit(StatusPacket, empty_list()),
        Rejected(PacketOutcome::QueueRejected)
    );
    assert_close(&mut host, &excess, false);
    assert_eq!(
        oversized.submit(StatusPacket, control_bytes(queue::CONTROL_BYTES + 1)),
        Rejected(PacketOutcome::OversizedControl)
    );
    assert_close(&mut host, &oversized, true);
    drop(held);
    assert_eq!(producer.submit(StatusPacket, empty_list()), Queued);
    drop(take_packet(&mut host));
    assert_eq!(host.benchmark_retained_bytes(), 0);
}

#[test]
fn configured_pressure_rejects_the_source_without_leaking_payloads() {
    let mut host = host();
    host.configure_pressure(PressureConfig {
        peer_queue_limit: 1,
        peer_time_limit: Duration::from_millis(10),
        peer_time_window: Duration::from_secs(10),
        ..Default::default()
    });
    let producer = connect_ready(&mut host, node(1));
    let slow = connect_ready(&mut host, node(2));
    host.record_processing(slow.peer(), Duration::from_millis(11));
    for _ in 0..2 {
        assert_eq!(producer.submit(TransactionPacket, empty_list()), Queued);
    }
    assert_eq!(
        slow.submit(TransactionPacket, empty_list()),
        Rejected(PacketOutcome::ReaderPressure)
    );
    assert_close(&mut host, &slow, false);
    assert_eq!(host.benchmark_retained_bytes(), 2);
    drop((take_packet(&mut host), take_packet(&mut host)));
    assert_eq!(host.benchmark_retained_bytes(), 0);
}

#[test]
fn memory_writer_shares_validation_and_excludes_socket_write_counters() {
    let writes = Arc::new(Mutex::new(Vec::new()));
    let output = writes.clone();
    let mut host = SocketHost::bind_benchmark(
        1,
        Box::new(move |peer, kind, payload| {
            let mut output = output.lock().unwrap();
            output.push((peer.clone(), kind, payload.to_vec()));
            ensure!(output.len() == 1, "injected writer failure");
            Ok(())
        }),
    )
    .unwrap();
    let collector = Arc::new(PacketCollector::default());
    host.configure_packet_collector(Some(collector.clone()));
    let peer = connect_ready(&mut host, node(1));
    let (outcome, result) = host.send_with_status(peer.peer(), StatusPacket, &[0xc1]);
    assert_eq!(outcome, Some(PacketWriteOutcome::Rejected));
    assert!(result.is_err());
    assert!(host.is_live(peer.peer()));
    for expected in [
        PacketWriteOutcome::MemoryAccepted,
        PacketWriteOutcome::MemoryFailed,
    ] {
        let (outcome, result) = host.send_with_status(peer.peer(), StatusPacket, &[0xc0]);
        assert_eq!(outcome, Some(expected));
        assert_eq!(
            result.is_ok(),
            expected == PacketWriteOutcome::MemoryAccepted
        );
    }
    assert_close(&mut host, &peer, false);
    let _replacement = connect_ready(&mut host, node(1));
    let (outcome, result) = host.send_with_status(peer.peer(), StatusPacket, &[0xc0]);
    assert_eq!(outcome, None);
    assert!(result.is_err());
    assert_eq!(
        *writes.lock().unwrap(),
        vec![(peer.peer().clone(), StatusPacket, vec![0xc0]); 2]
    );
    assert!(
        collector
            .snapshot()
            .rows
            .iter()
            .all(|row| row.outbound == 0)
    );
    assert_eq!(
        host.connection_metrics().snapshot().inbound,
        Default::default()
    );
}

#[test]
fn stop_retires_queued_packets_even_with_live_producer_clones() {
    let mut host = host();
    let peer = connect_ready(&mut host, node(1));
    let clone = peer.clone();
    assert_eq!(clone.submit(PbftBlocksBundlePacket, empty_list()), Queued);
    let store = host.packets.proposal_store();
    assert_eq!(store.retained_bytes(), 1);
    host.shutdown_handle().stop();
    assert_eq!(
        clone.submit(PbftBlocksBundlePacket, empty_list()),
        Rejected(PacketOutcome::ReaderSession)
    );
    assert_close(&mut host, &peer, false);
    drop(host);
    assert_eq!(store.retained_bytes(), 0);
    assert_eq!(
        peer.submit(PbftBlocksBundlePacket, empty_list()),
        Rejected(PacketOutcome::ReaderSession)
    );
}
