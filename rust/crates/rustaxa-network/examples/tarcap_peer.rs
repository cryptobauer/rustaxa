//! Loopback peer for the pure-C++ Aleth interoperability harness.

use std::net::{TcpListener, TcpStream};

use alloy_primitives::keccak256;
use anyhow::{Context, Result, bail, ensure};
use rlp::RlpStream;
use rustaxa_network::packet::PacketType;
use rustaxa_network::transport::{
    CAPABILITY_OFFSET, FRAME_LIMIT, Message, Session, SessionConfig, SessionReader, SessionWriter,
    TarcapVersion, node_id,
};
use rustaxa_types::ethereum::NodeId;
use secp256k1::SecretKey;

fn main() -> Result<()> {
    let mut secret_bytes = [0; 32];
    secret_bytes[31] = 1;
    let secret = SecretKey::from_byte_array(&secret_bytes)?;
    let identity = hex::encode(node_id(&secret).0.as_bytes());
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.as_slice() == ["identity"] {
        println!("{identity}");
        return Ok(());
    }

    let (mode, port, peer, version, count) = match args.as_slice() {
        [mode, port, peer, version] => (mode, port, peer, version, 1),
        [mode, port, peer, version, count] => (mode, port, peer, version, count.parse()?),
        _ => bail!("usage: tarcap_peer <listen|dial|dial-eip8> <port> <peer-key> <5|6> [sessions]"),
    };
    ensure!(count > 0, "session count must be positive");
    let port = port.parse::<u16>()?;
    let peer = NodeId::new(
        hex::decode(peer)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("expected a 64-byte peer key"))?,
    );
    let version = match version.as_str() {
        "5" => TarcapVersion::V5,
        "6" => TarcapVersion::V6,
        _ => bail!("expected tarcap version 5 or 6"),
    };

    if mode == "listen" {
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        let port = listener.local_addr()?.port();
        println!("READY {port} {identity}");
        let config = SessionConfig {
            listen_port: port,
            ..SessionConfig::default()
        };
        for sequence in 1..=count {
            let session = Session::accept(listener.accept()?.0, secret, &config)?;
            check_session(session, peer, version, sequence)?;
        }
    } else {
        ensure!(
            matches!(mode.as_str(), "dial" | "dial-eip8"),
            "unknown mode"
        );
        let config = SessionConfig::default();
        for sequence in 1..=count {
            let socket = TcpStream::connect(("127.0.0.1", port))?;
            let session = if mode == "dial-eip8" {
                Session::connect(socket, secret, peer, &config)?
            } else {
                #[cfg(feature = "transport-test-legacy-dial")]
                {
                    Session::connect_legacy_for_test(socket, secret, peer, &config)?
                }
                #[cfg(not(feature = "transport-test-legacy-dial"))]
                {
                    bail!("legacy dial requires the transport-test-legacy-dial feature");
                }
            };
            check_session(session, peer, version, sequence)?;
        }
    }
    println!("PASS");
    Ok(())
}

fn check_session(
    session: Session,
    peer: NodeId,
    version: TarcapVersion,
    sequence: usize,
) -> Result<()> {
    let (info, mut reader, mut writer) = session.into_parts();
    ensure!(info.peer == peer, "authenticated peer key differs");
    ensure!(info.version == version, "negotiated capability differs");
    ensure!(
        info.capability_offset == CAPABILITY_OFFSET,
        "tarcap offset differs"
    );
    ensure!(info.peer_wire_version == 1029, "peer Hello version differs");
    println!(
        "CONNECTED taraxa/{} peer={} offset={} session={sequence} hello={}",
        u32::from(version),
        hex::encode(info.peer.0.as_bytes()),
        info.capability_offset,
        info.peer_wire_version,
    );

    let mut status = RlpStream::new_list(5);
    status
        .append(&1u64)
        .append(&1u64)
        .append(&0u64)
        .append(&false)
        .begin_list(0);
    check_echo(
        &mut reader,
        &mut writer,
        PacketType::StatusPacket,
        &status.out(),
        "status",
    )?;
    for size in [499, 500, FRAME_LIMIT - 1, FRAME_LIMIT, FRAME_LIMIT + 1] {
        let prefix_len = if size < 65_540 { 4 } else { 5 };
        let data: Vec<u8> = (0..size - prefix_len)
            .map(|i| ((i % 251) as u8) ^ 0xd1)
            .collect();
        let encoded = rlp::encode(&data);
        ensure!(encoded.len() + 1 == size, "fixture size differs");
        check_echo(
            &mut reader,
            &mut writer,
            PacketType::HighPriorityPackets,
            &encoded,
            "payload",
        )?;
    }
    Ok(())
}

fn check_echo(
    reader: &mut SessionReader,
    writer: &mut SessionWriter,
    packet_type: PacketType,
    payload: &[u8],
    kind: &str,
) -> Result<()> {
    let size = payload.len() + 1;
    let sent = writer
        .send_packet(packet_type, payload)
        .with_context(|| format!("send {kind} ({size} bytes)"))?;
    loop {
        let (message, received) = reader
            .receive()
            .with_context(|| format!("receive {kind} ({size} bytes)"))?;
        match message {
            Message::Ping => writer.send_pong()?,
            Message::Pong => {}
            Message::Packet {
                packet_type: echoed_type,
                payload: echoed_bytes,
            } => {
                ensure!(
                    echoed_type == packet_type && echoed_bytes == payload,
                    "echo differs for {kind} ({size} bytes)"
                );
                let frames = 1 + size / FRAME_LIMIT;
                let compressed = size / FRAME_LIMIT + usize::from(size % FRAME_LIMIT >= 500);
                ensure!(
                    sent.frames == frames && received.frames == frames,
                    "incorrect frame count for {kind} ({size} bytes)"
                );
                ensure!(
                    sent.compressed == compressed && received.compressed == compressed,
                    "incorrect compressed count for {kind} ({size} bytes)"
                );
                println!(
                    "ECHO {kind} bytes={size} sent_frames={} received_frames={} compressed_frames={} payload_keccak={}",
                    sent.frames,
                    received.frames,
                    received.compressed,
                    keccak256(payload),
                );
                return Ok(());
            }
            Message::Disconnect { reason } => bail!("peer disconnected with reason {reason}"),
        }
    }
}
