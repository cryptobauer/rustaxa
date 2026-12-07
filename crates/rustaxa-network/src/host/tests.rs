//! Exercises the real host queue across authenticated socket replacement.

use std::{io::Write, time::Instant};

use super::*;
use crate::{
    telemetry::PacketOutcome,
    transport::{Message, SessionConfig, TarcapVersion, node_id},
};

mod status_admission;

fn local_node(host: &SocketHost) -> NodeId {
    match &host.io {
        HostIo::Socket { local_node, .. } => *local_node,
        #[cfg(feature = "packet_pipeline_bench")]
        HostIo::Benchmark(_) => panic!("expected a socket host"),
    }
}

fn next_event(host: &mut SocketHost) -> HostEvent {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "host event timed out");
        if let Some(event) = host.poll().unwrap() {
            return event;
        }
    }
}

fn dial(host: &mut SocketHost, peer_secret: SecretKey) -> (PeerRef, SessionReader, SessionWriter) {
    dial_versions(host, peer_secret, &[TarcapVersion::V5, TarcapVersion::V6])
}

fn dial_versions(
    host: &mut SocketHost,
    peer_secret: SecretKey,
    versions: &'static [TarcapVersion],
) -> (PeerRef, SessionReader, SessionWriter) {
    let (peer, reader, writer) = authenticate(host, peer_secret, versions);
    host.mark_ready(&peer).unwrap();
    (peer, reader, writer)
}

fn authenticate(
    host: &mut SocketHost,
    peer_secret: SecretKey,
    versions: &'static [TarcapVersion],
) -> (PeerRef, SessionReader, SessionWriter) {
    let address = host.address();
    let expected = local_node(host);
    let dial = thread::spawn(move || {
        let socket = TcpStream::connect(address).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        Session::connect(
            socket,
            peer_secret,
            expected,
            &SessionConfig {
                versions,
                ..Default::default()
            },
        )
        .unwrap()
    });
    let HostEvent::Open(peer, _) = next_event(host) else {
        panic!("expected negotiated session");
    };
    let (_, reader, writer) = dial.join().unwrap().into_parts();
    (peer, reader, writer)
}

#[test]
fn stale_packet_retires_without_access_and_cannot_send_to_replacement() {
    let mut host = SocketHost::bind(HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        secret: [1; 32],
        max_peers: 1,
    })
    .unwrap();
    assert!(!host.dial(local_node(&host), host.address()).unwrap());
    let secret = SecretKey::from_byte_array(&[2; 32]).unwrap();
    let (original, reader, mut writer) = dial(&mut host, secret);
    writer
        .send_packet(PacketType::TransactionPacket, &[0xc0])
        .unwrap();
    let HostEvent::Packet(old_packet) = next_event(&mut host) else {
        panic!("expected queued transaction");
    };
    assert_eq!(host.packets.retained_bytes(), 1);
    drop((reader, writer));
    let HostEvent::Close { peer, malicious } = next_event(&mut host) else {
        panic!("expected socket close");
    };
    assert_eq!(peer, original);
    assert!(!malicious);
    assert_eq!(
        host.registry.record(original.node),
        Err(crate::peers::PeerRegistryError::UnknownPeer {
            peer: original.node
        })
    );

    let (replacement, mut reader, _writer) = dial(&mut host, secret);
    assert_eq!(original.node, replacement.node);
    assert_ne!(original.session, replacement.session);
    assert!(
        host.send(&original, PacketType::TransactionPacket, &[0xc0])
            .is_err()
    );
    assert_eq!(
        old_packet.dispatch(
            |source| host.accepts(source),
            |_, _| panic!("obsolete payload borrowed")
        ),
        Ok(None::<()>)
    );
    assert_eq!(host.packets.retained_bytes(), 0);

    host.ping_all();
    assert_eq!(reader.receive().unwrap().0, Message::Ping);
    host.send(&replacement, PacketType::TransactionPacket, &[0xc0])
        .unwrap();
    assert!(matches!(
        reader.receive().unwrap().0,
        Message::Packet {
            packet_type: PacketType::TransactionPacket,
            ..
        }
    ));
}

#[test]
fn deep_sync_and_proposal_barrier_keep_control_live_and_retire_queued_work_on_stop() {
    let mut host = SocketHost::bind(HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        secret: [1; 32],
        max_peers: 1,
    })
    .unwrap();
    let (_peer, mut reader, mut writer) =
        dial(&mut host, SecretKey::from_byte_array(&[2; 32]).unwrap());
    host.set_deep_sync(true);
    writer
        .send_packet(PacketType::TransactionPacket, &[0xc0])
        .unwrap();
    writer
        .send_packet(PacketType::StatusPacket, &[0xc0])
        .unwrap();
    let HostEvent::Packet(control) = next_event(&mut host) else {
        panic!("expected status");
    };
    assert_eq!(control.source().packet_type, PacketType::StatusPacket);
    drop(control);
    assert_eq!(host.queued_packets(), 0);
    assert_eq!(host.packets.retained_bytes(), 0);

    host.set_deep_sync(false);
    writer
        .send_packet(PacketType::TransactionPacket, &[0xc0])
        .unwrap();
    writer
        .send_packet(PacketType::StatusPacket, &[0xc0])
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let control = loop {
        assert!(Instant::now() < deadline, "control packet timed out");
        if let Some(HostEvent::Packet(packet)) = host
            .try_poll_filtered(true, |kind| kind != PacketType::TransactionPacket)
            .unwrap()
        {
            break packet;
        }
        thread::yield_now();
    };
    assert_eq!(control.source().packet_type, PacketType::StatusPacket);
    drop(control);
    let HostEvent::Packet(transaction) = next_event(&mut host) else {
        panic!("expected queued transaction");
    };
    assert_eq!(
        transaction.source().packet_type,
        PacketType::TransactionPacket
    );
    drop(transaction);

    for _ in 0..128 {
        writer
            .send_packet(PacketType::PbftBlocksBundlePacket, &[0xc0])
            .unwrap();
    }
    writer
        .send_packet(PacketType::StatusPacket, &[0xc0])
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let control = loop {
        assert!(
            Instant::now() < deadline,
            "control traffic was blocked by retained proposals"
        );
        if let Some(event) = host.poll_ready(false).unwrap() {
            break event;
        }
    };
    let HostEvent::Packet(control) = control else {
        panic!("expected status");
    };
    assert_eq!(control.source().packet_type, PacketType::StatusPacket);
    drop(control);
    let proposals = host.packets.proposal_store();
    assert_eq!(host.queued_packets(), 128);
    assert_eq!(proposals.retained_bytes(), 128);
    let HostEvent::Packet(proposal) = next_event(&mut host) else {
        panic!("expected queued proposal after the barrier opens");
    };
    assert_eq!(
        proposal.source().packet_type,
        PacketType::PbftBlocksBundlePacket
    );
    drop(proposal);
    assert_eq!(host.queued_packets(), 127);
    assert_eq!(proposals.retained_bytes(), 127);
    host.shutdown_handle().stop();
    drop(host);
    assert_eq!(proposals.retained_bytes(), 0);
    assert!(reader.receive().is_err());
}

#[test]
fn connection_counters_distinguish_failed_dials_and_handshakes_from_shutdown() {
    let mut host = SocketHost::bind(HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        secret: [1; 32],
        max_peers: 2,
    })
    .unwrap();
    let metrics = host.connection_metrics();
    let peer = node_id(&SecretKey::from_byte_array(&[2; 32]).unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let unreachable = listener.local_addr().unwrap();
    drop(listener);

    assert!(!host.dial(local_node(&host), unreachable).unwrap());
    for failed_dials in 1..=2 {
        assert!(host.dial(peer, unreachable).unwrap());
        assert!(!host.dial(peer, unreachable).unwrap());
        wait_for_handshakes(&mut host, |host| host.pending.is_empty());
        assert_eq!(
            metrics.snapshot().outbound,
            ConnectionDirectionMetrics {
                attempts: failed_dials,
                tcp_dial_failed: failed_dials,
                ..Default::default()
            }
        );
    }

    let mut invalid = TcpStream::connect(host.address()).unwrap();
    invalid.write_all(&[0]).unwrap();
    invalid.shutdown(std::net::Shutdown::Write).unwrap();
    wait_for_handshakes(&mut host, |_| {
        metrics.snapshot().inbound.handshake_failed == 1
    });
    assert_eq!(
        metrics.snapshot().inbound,
        ConnectionDirectionMetrics {
            attempts: 1,
            handshake_failed: 1,
            ..Default::default()
        }
    );

    let inbound = TcpStream::connect(host.address()).unwrap();
    let outbound_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    assert!(
        host.dial(peer, outbound_listener.local_addr().unwrap())
            .unwrap()
    );
    wait_for_handshakes(&mut host, |host| {
        host.pending.len() == 2 && metrics.snapshot().outbound.attempts == 3
    });
    assert!(!host.dial(NodeId::new([0x42; 64]), unreachable).unwrap());
    host.shutdown_handle().stop();
    drop(host);
    drop((inbound, outbound_listener, invalid));

    assert_eq!(
        metrics.snapshot(),
        ConnectionMetricsSnapshot {
            inbound: ConnectionDirectionMetrics {
                attempts: 2,
                handshake_failed: 1,
                cancelled: 1,
                ..Default::default()
            },
            outbound: ConnectionDirectionMetrics {
                attempts: 3,
                tcp_dial_failed: 2,
                cancelled: 1,
                ..Default::default()
            }
        }
    );
}

#[test]
fn authenticated_sessions_count_usable_admission_and_pressure_refusal_separately() {
    let mut host = SocketHost::bind(HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        secret: [1; 32],
        max_peers: 2,
    })
    .unwrap();
    host.configure_pressure(PressureConfig {
        queue_limit: 1,
        ..Default::default()
    });
    let metrics = host.connection_metrics();
    let (peer, _reader, _writer) = dial(&mut host, SecretKey::from_byte_array(&[2; 32]).unwrap());
    host.mark_ready(&peer).unwrap();
    assert_eq!(
        metrics.snapshot().inbound,
        ConnectionDirectionMetrics {
            attempts: 1,
            authenticated: 1,
            usable: 1,
            ..Default::default()
        }
    );

    for _ in 0..2 {
        host.packets
            .push(
                PacketSource {
                    peer: peer.clone(),
                    capability_version: 6,
                    packet_type: PacketType::TransactionPacket,
                    packet_id: 0,
                },
                bytes::Bytes::from_static(&[0xc0]),
            )
            .unwrap();
    }
    host.set_ready_counts([6; 2]);
    let deadline = Instant::now() + Duration::from_secs(5);
    for lane in [5, 6] {
        while !host.pressure.reject(lane, 2, &Processing::default()) {
            assert!(Instant::now() < deadline, "queue pressure timed out");
            thread::yield_now();
        }
    }
    let address = host.address();
    let expected = local_node(&host);
    let dial = thread::spawn(move || {
        let socket = TcpStream::connect(address).unwrap();
        let secret = SecretKey::from_byte_array(&[3; 32]).unwrap();
        Session::connect(socket, secret, expected, &SessionConfig::default()).unwrap()
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while metrics.snapshot().inbound.pressure_refused == 0 {
        assert!(Instant::now() < deadline, "pressure refusal timed out");
        assert!(host.try_poll_filtered(true, |_| false).unwrap().is_none());
        thread::yield_now();
    }
    let (_, mut reader, _writer) = dial.join().unwrap().into_parts();
    assert_eq!(
        reader.receive().unwrap().0,
        Message::Disconnect { reason: 0x10 }
    );
    assert_eq!(
        metrics.snapshot().inbound,
        ConnectionDirectionMetrics {
            attempts: 2,
            authenticated: 2,
            pressure_refused: 1,
            usable: 1,
            ..Default::default()
        }
    );
}

fn wait_for_handshakes(host: &mut SocketHost, condition: impl Fn(&SocketHost) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "handshake state timed out");
        assert!(host.poll().unwrap().is_none());
        if condition(host) {
            return;
        }
    }
}

#[test]
fn packet_observations_distinguish_versions_filters_queueing_and_writes() {
    let mut host = SocketHost::bind(HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        secret: [1; 32],
        max_peers: 2,
    })
    .unwrap();
    let collector = Arc::new(PacketCollector::default());
    host.configure_packet_collector(Some(collector.clone()));
    assert_eq!(collector.snapshot().rows.len(), 27);

    let (v5, mut reader, mut v5_writer) = dial_versions(
        &mut host,
        SecretKey::from_byte_array(&[2; 32]).unwrap(),
        &[TarcapVersion::V5],
    );
    let (v6, _v6_reader, mut v6_writer) = dial_versions(
        &mut host,
        SecretKey::from_byte_array(&[3; 32]).unwrap(),
        &[TarcapVersion::V6],
    );
    host.set_deep_sync(true);
    v5_writer
        .send_packet(PacketType::TransactionPacket, &[0xc0])
        .unwrap();
    v5_writer
        .send_packet(PacketType::StatusPacket, &[0xc0])
        .unwrap();
    let HostEvent::Packet(mut control) = next_event(&mut host) else {
        panic!("expected status");
    };
    control
        .take_capture()
        .unwrap()
        .finish(PacketOutcome::DomainAccepted);
    let first = collector.snapshot();
    let transaction = first
        .rows
        .iter()
        .find(|row| row.version == 5 && row.kind == "TransactionPacket")
        .unwrap();
    assert_eq!(
        (
            transaction.received,
            transaction.received_delta,
            transaction.admitted
        ),
        (1, 1, 0)
    );
    assert_eq!(transaction.outcomes["reader_deep_sync"], 1);
    let filtered = first
        .traces
        .iter()
        .find(|trace| trace.kind == "TransactionPacket")
        .unwrap();
    assert_eq!(filtered.source.peer, v5);
    assert!(filtered.source.packet_id >= (1 << 63));
    assert_eq!(filtered.stages[0].decision, "reader_deep_sync");
    assert!(filtered.references.is_empty());
    assert_eq!(filtered.references_omitted, 0);

    host.set_deep_sync(false);
    let mut expected = 0;
    for (version, writer) in [(5, &mut v5_writer), (6, &mut v6_writer)] {
        for value in 0..u8::from(PacketType::PacketCount) {
            let kind = PacketType::try_from(value).unwrap();
            if kind.is_priority_marker()
                || (version == 5 && kind == PacketType::PbftBlocksBundlePacket)
            {
                continue;
            }
            writer.send_packet(kind, &[0xc0]).unwrap();
            expected += 1;
        }
    }
    for _ in 0..expected {
        let HostEvent::Packet(mut packet) = next_event(&mut host) else {
            panic!("expected packet");
        };
        let packet_id = packet.source().packet_id;
        if let Some(capture) = packet.take_capture() {
            assert_eq!(capture.packet_id(), packet_id);
            capture.finish(PacketOutcome::DomainAccepted);
        }
        assert_eq!(
            packet.dispatch(
                |source| host.accepts(source),
                |_, payload| payload == [0xc0]
            ),
            Ok(Some(true))
        );
    }
    assert!(host.send(&v5, PacketType::StatusPacket, &[0xc1]).is_err());
    host.send(&v5, PacketType::StatusPacket, &[0xc0]).unwrap();
    assert!(matches!(
        reader.receive().unwrap().0,
        Message::Packet {
            packet_type: PacketType::StatusPacket,
            ..
        }
    ));
    let snapshot = collector.snapshot();
    assert_eq!(snapshot.queue_depth, [0; 3]);
    assert_eq!(snapshot.rows.len(), expected);
    for row in &snapshot.rows {
        assert_eq!(row.received_delta, 1);
        assert_eq!(
            row.outbound,
            u64::from(row.version == 5 && row.kind == "StatusPacket")
        );
    }
    let bundle = snapshot
        .traces
        .iter()
        .find(|trace| trace.kind == "PbftBlocksBundlePacket")
        .unwrap();
    assert_eq!(bundle.source.peer, v6);
    assert!(bundle.complete);
    assert_eq!(bundle.stages[0].decision, "admitted");
    assert_eq!(bundle.stages[1].decision, "dequeued");
    assert!(bundle.stages[0].end_us <= bundle.stages[1].start_us);
}

#[test]
fn packet_observations_count_queue_capacity_rejection_and_shutdown_gaps() {
    let mut host = SocketHost::bind(HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        secret: [1; 32],
        max_peers: 1,
    })
    .unwrap();
    let collector = Arc::new(PacketCollector::default());
    host.configure_packet_collector(Some(collector.clone()));
    let source = PacketSource {
        peer: PeerRef::new(NodeId::new([0x42; 64]), crate::peers::SessionId(1)),
        capability_version: 6,
        packet_type: PacketType::PbftBlocksBundlePacket,
        packet_id: 0,
    };
    for index in 0..=128 {
        let capture = collector.receive(&source);
        let admission = host.packets.push_observed(
            source.clone(),
            bytes::Bytes::from_static(&[0xc0]),
            Some(&collector),
            capture,
        );
        assert_eq!(admission.is_ok(), index < 128);
    }
    let snapshot = collector.snapshot();
    let row = snapshot
        .rows
        .iter()
        .find(|row| row.kind == "PbftBlocksBundlePacket")
        .unwrap();
    assert_eq!((row.received, row.admitted), (129, 128));
    assert_eq!(row.outcomes["queue_rejected"], 1);
    assert_eq!(snapshot.queue_depth, [0, 0, 128]);
    assert_eq!(snapshot.capture_drops, 0);
    assert_eq!(snapshot.traces.len(), 1);
    assert_eq!(snapshot.traces[0].stages[0].to, "packet_queue");
    assert_eq!(snapshot.traces[0].outcome, "queue_rejected");

    drop(host);
    let stopped = collector.snapshot();
    assert_eq!(stopped.queue_depth, [0; 3]);
    assert_eq!(stopped.capture_drops, 8);
    assert_eq!(
        stopped
            .traces
            .iter()
            .filter(|trace| !trace.complete)
            .count(),
        8
    );
}
