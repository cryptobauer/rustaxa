//! Exercises the real host queue across authenticated socket replacement.

use std::time::Instant;

use super::*;
use crate::transport::node_id;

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
    let address = host.address();
    let expected = node_id(&host.secret);
    let dial = thread::spawn(move || {
        let socket = TcpStream::connect(address).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        Session::connect(socket, peer_secret, expected, &SessionConfig::default()).unwrap()
    });
    let HostEvent::Open(peer, _) = next_event(host) else {
        panic!("expected negotiated session");
    };
    let (_, reader, writer) = dial.join().unwrap().into_parts();
    host.mark_ready(&peer).unwrap();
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
    assert!(!host.dial(node_id(&host.secret), host.address()).unwrap());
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
