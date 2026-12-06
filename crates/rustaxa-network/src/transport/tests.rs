use std::io::{Cursor, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use alloy_primitives::B512;
use bytes::BytesMut;
use proptest::prelude::*;
use reth_ecies::algorithm::ECIES;

use super::framing::{
    COMPRESSION_THRESHOLD, SINGLE_FRAME, read_body, read_header, read_packet, write_frame,
    write_packet,
};
use super::*;

fn keys() -> (SecretKey, SecretKey) {
    (
        SecretKey::from_byte_array(&[1; 32]).unwrap(),
        SecretKey::from_byte_array(&[2; 32]).unwrap(),
    )
}

fn sockets() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    (client, server)
}

fn frame_states() -> (FrameEgress, FrameIngress) {
    let (client_key, server_key) = keys();
    let remote = B512::from_slice(node_id(&server_key).0.as_bytes());
    let mut client = ECIES::new_client(client_key, remote).unwrap();
    let mut server = ECIES::new_server(server_key).unwrap();
    let mut auth = BytesMut::new();
    client.write_auth(&mut auth);
    server.read_auth(&mut auth).unwrap();
    let mut ack = BytesMut::new();
    server.write_ack(&mut ack);
    client.read_ack(&mut ack).unwrap();
    let (_, writer) = client.into_frame_states().unwrap();
    let (reader, _) = server.into_frame_states().unwrap();
    (writer, reader)
}

#[test]
fn eip8_session_uses_independent_directions_and_negotiates_highest_shared_version() {
    let (client_socket, server_socket) = sockets();
    let (client_key, server_key) = keys();
    thread::scope(|scope| {
        let server = scope.spawn(|| {
            let server_config = SessionConfig {
                versions: &[TarcapVersion::V6, TarcapVersion::V5],
                ..SessionConfig::default()
            };
            let (info, mut reader, writer) =
                Session::accept(server_socket, server_key, &server_config)
                    .unwrap()
                    .into_parts();
            assert_eq!(info.peer, node_id(&client_key));
            assert_eq!(info.version, TarcapVersion::V6);
            assert_eq!(info.capability_offset, CAPABILITY_OFFSET);
            assert_eq!(info.peer_wire_version, 1029);
            assert!(writer.socket.nodelay().unwrap());
            let _writer = exchange_pings(&mut reader, writer);
            let (message, _) = reader.receive().unwrap();
            assert_eq!(message, Message::Disconnect { reason: 8 });
        });

        let (info, mut reader, writer) = Session::connect(
            client_socket,
            client_key,
            node_id(&server_key),
            &SessionConfig::default(),
        )
        .unwrap()
        .into_parts();
        assert_eq!(info.peer, node_id(&server_key));
        assert_eq!(info.version, TarcapVersion::V6);
        assert!(writer.socket.nodelay().unwrap());
        exchange_pings(&mut reader, writer)
            .send_disconnect(8)
            .unwrap();
        server.join().unwrap();
    });
}

#[test]
fn old_hello_client_name_keeps_legacy_dag_repair_policy() {
    let (client, server) = sockets();
    let (client_key, server_key) = keys();
    thread::scope(|scope| {
        let listener = scope.spawn(|| {
            let old = SessionConfig {
                client_name: "rustaxa",
                ..SessionConfig::default()
            };
            let (info, _, _) = Session::accept(server, server_key, &old)
                .unwrap()
                .into_parts();
            assert!(info.peer_supports_period_dag_repair);
        });
        let (info, _, _) = Session::connect(
            client,
            client_key,
            node_id(&server_key),
            &SessionConfig::default(),
        )
        .unwrap()
        .into_parts();
        assert!(!info.peer_supports_period_dag_repair);
        listener.join().unwrap();
    });
}

#[test]
fn listener_accepts_legacy_auth_and_replies_to_ping() {
    let (client, server) = sockets();
    let (client_key, server_key) = keys();
    let config = SessionConfig::default();
    thread::scope(|scope| {
        let listener = scope.spawn(|| {
            let (info, mut reader, mut writer) = Session::accept(server, server_key, &config)
                .unwrap()
                .into_parts();
            assert_eq!(info.peer, node_id(&client_key));
            assert_eq!(reader.receive().unwrap().0, Message::Ping);
            writer.send_pong().unwrap();
        });
        let (_, mut reader, mut writer) = Session::establish(
            client,
            client_key,
            Direction::LegacyOutgoing(node_id(&server_key)),
            &config,
        )
        .unwrap()
        .into_parts();
        writer.send_ping().unwrap();
        assert_eq!(reader.receive().unwrap().0, Message::Pong);
        listener.join().unwrap();
    });
}

fn exchange_pings(reader: &mut SessionReader, mut writer: SessionWriter) -> SessionWriter {
    thread::scope(|scope| {
        let send = scope.spawn(move || {
            writer.send_ping().unwrap();
            writer
        });
        assert_eq!(reader.receive().unwrap().0, Message::Ping);
        let mut writer = send.join().unwrap();
        writer.send_pong().unwrap();
        assert_eq!(reader.receive().unwrap().0, Message::Pong);
        writer
    })
}

#[test]
fn handshake_times_out_and_closes_even_if_a_tcp_clone_remains() {
    let (mut client, server) = sockets();
    let _server_clone = server.try_clone().unwrap();
    client.write_all(&[0]).unwrap();
    let (_, server_key) = keys();
    let config = SessionConfig {
        handshake_timeout: Duration::from_millis(100),
        ..SessionConfig::default()
    };
    let error = Session::accept(server, server_key, &config).err().unwrap();
    let io = error.downcast_ref::<io::Error>().unwrap();
    assert!(matches!(
        io.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    ));
    client
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    assert_eq!(client.read(&mut [0; 1]).unwrap(), 0);
}

#[test]
fn packet_read_deadline_starts_on_the_first_bytes() {
    let (client, server) = sockets();
    let mut remote_wire = server.try_clone().unwrap();
    let (client_key, server_key) = keys();
    let config = SessionConfig {
        packet_timeout: Duration::from_millis(100),
        ..SessionConfig::default()
    };
    thread::scope(|scope| {
        let remote =
            scope.spawn(|| Session::accept(server, server_key, &SessionConfig::default()).unwrap());
        let mut local =
            Session::connect(client, client_key, node_id(&server_key), &config).unwrap();
        let _remote = remote.join().unwrap();
        remote_wire.write_all(&[0]).unwrap();
        let error = local.reader.receive().unwrap_err();
        let io = error.downcast_ref::<io::Error>().unwrap();
        assert!(matches!(
            io.kind(),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
        ));
    });
}

#[test]
fn shutdown_unblocks_a_pending_read_on_the_other_half() {
    let (client, server) = sockets();
    let (client_key, server_key) = keys();
    thread::scope(|scope| {
        let server =
            scope.spawn(|| Session::accept(server, server_key, &SessionConfig::default()).unwrap());
        let client = Session::connect(
            client,
            client_key,
            node_id(&server_key),
            &SessionConfig::default(),
        )
        .unwrap();
        let (_, mut reader, writer) = client.into_parts();
        let mut remote = server.join().unwrap();
        let receive = scope.spawn(move || reader.receive());
        writer.close().unwrap();
        assert!(receive.join().unwrap().is_err());
        assert!(remote.reader.receive().is_err());
    });
}

#[test]
fn oversized_authenticated_hello_is_rejected_before_body_read() {
    let (mut writer, mut reader) = frame_states();
    let mut header = BytesMut::new();
    writer
        .write_header_with_data(&mut header, handshake::HELLO_LIMIT + 1, SINGLE_FRAME)
        .unwrap();
    let mut wire = Cursor::new(header);
    let (_, size) = read_header(&mut wire, &mut reader).unwrap();
    let error = read_body(&mut wire, &mut reader, size, handshake::HELLO_LIMIT).unwrap_err();
    assert!(error.to_string().contains("exceeds 1024"));
    assert_eq!(wire.position() as usize, ECIES::header_len());
}

#[test]
fn oversized_authenticated_lz4_frame_is_rejected_before_body_read() {
    let (mut writer, mut reader) = frame_states();
    let mut header = BytesMut::new();
    let mut compression = [0; 13];
    compression[..3].copy_from_slice(&[0xc2, 0x01, 0x80]);
    writer
        .write_header_with_data(&mut header, 0xff_ffff, compression)
        .unwrap();
    let mut wire = Cursor::new(header);
    let error = read_packet(&mut wire, &mut reader).unwrap_err();
    assert!(error.to_string().contains("frame length"));
    assert_eq!(wire.position() as usize, ECIES::header_len());
}

#[test]
fn malformed_authenticated_packet_metadata_is_rejected() {
    for (header, expected) in [
        (&[0xff][..], "truncated"),
        (&[0xc1, 0x82][..], "incomplete"),
        (&[0xc1, 0x02][..], "unknown compression ID"),
        (&[0xc2, 0x80, 0x01][..], "out-of-order"),
        (
            &[0xc7, 0x80, 0x80, 0x84, 0x04, 0x00, 0x00, 0x02][..],
            "invalid declared packet length",
        ),
        (
            &[0xc6, 0x80, 0x80, 0x83, 0xf0, 0x00, 0x00][..],
            "short first fragment",
        ),
    ] {
        let (mut writer, mut reader) = frame_states();
        let mut metadata = [0; 13];
        metadata[..header.len()].copy_from_slice(header);
        let mut wire = Vec::new();
        write_frame(&mut wire, &mut writer, metadata, &[CAPABILITY_OFFSET, 0xc0]).unwrap();
        let error = read_packet(&mut Cursor::new(wire), &mut reader).unwrap_err();
        assert!(error.to_string().contains(expected), "{header:?} {error:#}");
    }
}

fn fragment_metadata(compression: u8, sequence: usize, total: Option<usize>) -> [u8; 13] {
    let mut list = rlp::RlpStream::new_list(if total.is_some() { 3 } else { 2 });
    list.append(&compression);
    list.append(&sequence);
    if let Some(total) = total {
        list.append(&total);
    }
    let encoded = list.out();
    let mut metadata = [0; 13];
    metadata[..encoded.len()].copy_from_slice(&encoded);
    metadata
}

fn write_full_first_fragment(writer: &mut FrameEgress, total: usize) -> Vec<u8> {
    let mut body = vec![0x42; FRAME_LIMIT];
    body[0] = CAPABILITY_OFFSET;
    let mut wire = Vec::new();
    write_frame(
        &mut wire,
        writer,
        fragment_metadata(1, 0, Some(total)),
        &lz4_flex::block::compress(&body),
    )
    .unwrap();
    wire
}

#[test]
fn reader_rejects_authenticated_final_fragment_shorter_than_declared() {
    let (mut writer, mut reader) = frame_states();
    let mut wire = write_full_first_fragment(&mut writer, FRAME_LIMIT + 2);
    write_frame(
        &mut wire,
        &mut writer,
        fragment_metadata(0, 1, None),
        &[0x42],
    )
    .unwrap();

    let mut wire = Cursor::new(wire);
    let error = read_packet(&mut wire, &mut reader).unwrap_err();
    assert_eq!(error.to_string(), "incorrect reassembled length");
    assert_eq!(wire.position() as usize, wire.get_ref().len());
}

#[test]
fn reader_rejects_repeated_authenticated_total_before_continuation_body() {
    let (mut writer, mut reader) = frame_states();
    let total = FRAME_LIMIT + 2;
    let mut wire = write_full_first_fragment(&mut writer, total);
    let first_frame_end = wire.len();
    write_frame(
        &mut wire,
        &mut writer,
        fragment_metadata(0, 1, Some(total)),
        &[0x42; 2],
    )
    .unwrap();

    let mut wire = Cursor::new(wire);
    let error = read_packet(&mut wire, &mut reader).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("invalid declared packet length {total}")
    );
    assert_eq!(
        wire.position() as usize,
        first_frame_end + ECIES::header_len()
    );
}

#[test]
fn reader_rejects_corrupted_frame_body() {
    let (mut writer, mut reader) = frame_states();
    let mut wire = Vec::new();
    write_frame(&mut wire, &mut writer, SINGLE_FRAME, &[0x10, 0xc0]).unwrap();
    wire[ECIES::header_len()] ^= 1;
    let error = read_packet(&mut Cursor::new(wire), &mut reader).unwrap_err();
    assert!(error.to_string().contains("verify frame body"));
}

fn packet_round_trip(payload: &[u8]) -> (Bytes, FrameStats, FrameStats) {
    let (mut writer, mut reader) = frame_states();
    let mut wire = Vec::new();
    let sent = write_packet(&mut wire, &mut writer, CAPABILITY_OFFSET, payload).unwrap();
    let mut wire = Cursor::new(wire);
    let (packet, received) = read_packet(&mut wire, &mut reader).unwrap();
    assert_eq!(wire.position() as usize, wire.get_ref().len());
    (packet, sent, received)
}

const PROPERTY_PAYLOAD_LIMIT: usize = 4 * 1024;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn bounded_payload_round_trips(
        data in prop::collection::vec(any::<u8>(), 0..=PROPERTY_PAYLOAD_LIMIT - 3),
    ) {
        // The RLP byte string prefix uses at most three bytes for these inputs.
        let payload = rlp::encode(&data.as_slice());
        prop_assert!(payload.len() <= PROPERTY_PAYLOAD_LIMIT);
        let (packet, sent, received) = packet_round_trip(&payload);
        prop_assert_eq!(packet.split_first(), Some((&CAPABILITY_OFFSET, payload.as_ref())));
        prop_assert_eq!(sent, received);
        prop_assert_eq!(sent.frames, 1);
    }
}

fn check_packet_size(payload_len: usize, rlp_prefix_len: usize, expected: FrameStats) {
    let data = vec![0x42; payload_len - rlp_prefix_len];
    let payload = rlp::encode(&data.as_slice());
    assert_eq!(payload.len(), payload_len);
    let (packet, sent, received) = packet_round_trip(&payload);
    assert!(
        packet.split_first() == Some((&CAPABILITY_OFFSET, payload.as_ref())),
        "packet bytes changed at payload length {payload_len}"
    );
    assert_eq!(sent, expected, "payload length {payload_len}");
    assert_eq!(received, expected, "payload length {payload_len}");
}

#[test]
fn compression_starts_at_threshold_including_message_id() {
    check_packet_size(
        COMPRESSION_THRESHOLD - 2,
        3,
        FrameStats {
            frames: 1,
            compressed: 0,
        },
    );
    check_packet_size(
        COMPRESSION_THRESHOLD - 1,
        3,
        FrameStats {
            frames: 1,
            compressed: 1,
        },
    );
}

#[test]
fn fragmentation_boundary_round_trips() {
    check_packet_size(
        FRAME_LIMIT - 2,
        4,
        FrameStats {
            frames: 1,
            compressed: 1,
        },
    );
    check_packet_size(
        FRAME_LIMIT,
        4,
        FrameStats {
            frames: 2,
            compressed: 1,
        },
    );
}

#[test]
fn full_payload_at_limit_uses_more_than_two_fragments() {
    let (mut writer, mut reader) = frame_states();
    let mut payload = vec![0x42; PACKET_LIMIT - 1];
    let size = u32::try_from(payload.len() - 5).unwrap();
    payload[0] = 0xbb;
    payload[1..5].copy_from_slice(&size.to_be_bytes());
    let mut wire = Vec::new();
    let sent = write_packet(&mut wire, &mut writer, CAPABILITY_OFFSET, &payload).unwrap();
    let (result, received) = read_packet(&mut Cursor::new(wire), &mut reader).unwrap();
    assert_eq!(
        sent,
        FrameStats {
            frames: 5,
            compressed: 5
        }
    );
    assert_eq!(sent, received);
    let Message::Packet {
        packet_type,
        payload: actual,
    } = decode_message(result).unwrap()
    else {
        panic!("expected a tarcap packet")
    };
    assert_eq!(packet_type, PacketType::HighPriorityPackets);
    assert_eq!(actual, payload);
}

#[test]
fn full_fragment_of_incompressible_bytes_fits_the_wire_limit() {
    let (mut writer, mut reader) = frame_states();
    let mut seed = 1u32;
    let payload: Vec<_> = (0..FRAME_LIMIT - 1)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        })
        .collect();
    let mut wire = Vec::new();
    let sent = write_packet(&mut wire, &mut writer, CAPABILITY_OFFSET, &payload).unwrap();
    let (result, received) = read_packet(&mut Cursor::new(wire), &mut reader).unwrap();
    assert_eq!(
        sent,
        FrameStats {
            frames: 2,
            compressed: 1
        }
    );
    assert_eq!(sent, received);
    assert_eq!(&result[1..], payload);
}

#[test]
fn packet_envelope_must_be_complete_and_canonical() {
    for payload in [
        &[][..],
        &[0x81, 0x00],
        &[0xb8, 0x01, 0x54],
        &[0xc2, 0x01],
        &[0xc0, 0xc0],
    ] {
        assert!(check_envelope(payload).is_err(), "{payload:?}");
    }
    check_envelope(&[0xc0]).unwrap();
}

#[test]
fn base_protocol_controls_accept_extension_fields() {
    for (bytes, expected) in [
        (
            &[0x01, 0xc2, 0x08, 0x80][..],
            Message::Disconnect { reason: 8 },
        ),
        (&[0x02, 0xc1, 0x80][..], Message::Ping),
        (&[0x03, 0xc1, 0x80][..], Message::Pong),
    ] {
        assert_eq!(decode_message(Bytes::from_static(bytes)).unwrap(), expected);
    }
}

#[test]
fn local_writer_distinguishes_validation_rejection_from_socket_failure() {
    let (socket, _receiver) = sockets();
    let (egress, _) = frame_states();
    let mut writer = SessionWriter {
        socket,
        egress,
        packet_timeout: Duration::from_secs(1),
    };
    let (outcome, result) = writer.send_packet_with_status(PacketType::StatusPacket, &[0xc1]);
    assert_eq!(outcome, PacketWriteOutcome::Rejected);
    assert!(result.is_err());
    writer.close().unwrap();
    let (outcome, result) = writer.send_packet_with_status(PacketType::StatusPacket, &[0xc0]);
    assert_eq!(outcome, PacketWriteOutcome::Failed);
    assert!(result.is_err());
}
