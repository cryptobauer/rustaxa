use super::*;

#[test]
fn status_followed_by_traffic_survives_delayed_status_dispatch() {
    let mut host = SocketHost::bind(HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        secret: [1; 32],
        max_peers: 1,
    })
    .unwrap();
    let (peer, mut reader, mut writer) = authenticate(
        &mut host,
        SecretKey::from_byte_array(&[2; 32]).unwrap(),
        &[TarcapVersion::V6],
    );
    let mut initial = rlp::RlpStream::new_list(5);
    initial
        .append(&9_u64)
        .append(&1_u64)
        .append(&0_u64)
        .append(&false);
    initial.begin_list(7);
    initial.append(&42_u64).append(&[0x11_u8; 32].as_slice());
    initial.append(&1_u64).append(&14_u64).append(&1_u64);
    initial.append(&false).append(&0_u64);
    writer
        .send_packet(PacketType::StatusPacket, &initial.out())
        .unwrap();
    writer
        .send_packet(PacketType::GetPbftSyncPacket, &[0xc1, 0x0a])
        .unwrap();

    // Delay the consumer after the reader queues Status. The request is already on the wire.
    let deadline = Instant::now() + Duration::from_secs(5);
    while host.queued_packets() == 0 {
        assert!(Instant::now() < deadline, "initial status was not queued");
        thread::sleep(POLL_INTERVAL);
    }
    let deadline = Instant::now() + Duration::from_millis(250);
    while Instant::now() < deadline {
        if !host.is_live(&peer) {
            let closed = next_event(&mut host);
            assert!(matches!(closed, HostEvent::Close { .. }));
            panic!(
                "reader rejected traffic sent after initial status; remote received {:?}",
                reader.receive()
            );
        }
        thread::sleep(POLL_INTERVAL);
    }
    let HostEvent::Packet(status) = next_event(&mut host) else {
        panic!("expected initial status");
    };
    assert_eq!(status.source().packet_type, PacketType::StatusPacket);
    assert!(host.try_poll_ready(true).unwrap().is_none());
    host.mark_ready(&peer).unwrap();
    let HostEvent::Packet(request) = next_event(&mut host) else {
        panic!("expected catch-up request after admission");
    };
    assert_eq!(request.source().packet_type, PacketType::GetPbftSyncPacket);
    assert_eq!(request.source().peer, peer);
}

#[test]
fn traffic_without_status_still_closes_the_pending_session() {
    let mut host = SocketHost::bind(HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        secret: [1; 32],
        max_peers: 1,
    })
    .unwrap();
    let (peer, _reader, mut writer) = authenticate(
        &mut host,
        SecretKey::from_byte_array(&[2; 32]).unwrap(),
        &[TarcapVersion::V6],
    );
    writer
        .send_packet(PacketType::GetPbftSyncPacket, &[0xc1, 0x0a])
        .unwrap();
    assert!(matches!(
        next_event(&mut host),
        HostEvent::Close { peer: closed, malicious: false } if closed == peer
    ));
}
