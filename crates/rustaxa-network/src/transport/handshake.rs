//! ECIES auth, ack, and bounded Hello exchange.

use std::io::{Read, Write};
use std::net::TcpStream;

use alloy_primitives::B512;
use anyhow::{Context, Result, ensure};
use bytes::BytesMut;
use reth_ecies::algorithm::{ECIES, FrameEgress, FrameIngress, LEGACY_ACK_LEN, LEGACY_AUTH_LEN};
use rlp::{Rlp, RlpStream};
use rustaxa_types::ethereum::NodeId;
use secp256k1::SecretKey;

use super::framing::{SINGLE_FRAME, read_body, read_header, validate_hello_metadata, write_frame};
use super::socket::DeadlineIo;
use super::{SessionConfig, TarcapVersion};

pub(super) const HELLO_LIMIT: usize = 1024;
const AUTH_LIMIT: usize = 2048;
const ECIES_OVERHEAD: usize = 113;
const WIRE_VERSION: u32 = 1029;
const CAPABILITY: &[u8] = b"taraxa";

#[derive(Clone, Copy)]
pub(super) enum Direction {
    Incoming,
    Outgoing(NodeId),
    #[cfg(test)]
    LegacyOutgoing(NodeId),
}

pub(super) fn negotiate(
    socket: &mut TcpStream,
    secret: SecretKey,
    direction: Direction,
    config: &SessionConfig<'_>,
) -> Result<(super::SessionInfo, FrameIngress, FrameEgress)> {
    let read_timeout = socket.read_timeout()?;
    let write_timeout = socket.write_timeout()?;
    let mut io = DeadlineIo::new(socket, config.handshake_timeout)?;

    let encryption = authenticate(&mut io, secret, direction).context("RLPx authentication")?;
    let peer = NodeId::new(encryption.remote_id().0);
    let (mut ingress, mut egress) = encryption.into_frame_states()?;
    let (version, peer_wire_version, peer_supports_period_dag_repair) = hello(
        &mut io,
        &mut ingress,
        &mut egress,
        super::node_id(&secret),
        peer,
        config,
    )
    .context("decode peer Hello")?;

    socket.set_read_timeout(read_timeout)?;
    socket.set_write_timeout(write_timeout)?;
    Ok((
        super::SessionInfo {
            peer,
            version,
            capability_offset: super::CAPABILITY_OFFSET,
            peer_wire_version,
            peer_supports_period_dag_repair,
            remote_addr: socket.peer_addr()?,
        },
        ingress,
        egress,
    ))
}

fn authenticate(
    socket: &mut DeadlineIo<'_>,
    secret: SecretKey,
    direction: Direction,
) -> Result<ECIES> {
    let mut outgoing = BytesMut::new();
    let mut prefix = [0u8; 2];
    let mut encryption = match direction {
        Direction::Incoming => {
            let mut encryption = ECIES::new_server(secret)?;
            socket.read_exact(&mut prefix).context("read auth prefix")?;
            if let Some(auth) = read_legacy::<LEGACY_AUTH_LEN>(socket, prefix)? {
                // If the first EIP-8 length byte is 4, it can look like a legacy public key.
                let mut legacy = auth;
                if encryption.read_legacy_auth(&mut legacy).is_ok() {
                    encryption.write_legacy_ack(&mut outgoing);
                } else {
                    let mut auth = read_eip8(socket, &auth)?;
                    encryption.read_auth(&mut auth)?;
                    encryption.write_ack(&mut outgoing);
                }
            } else {
                let mut auth = read_eip8(socket, &prefix)?;
                encryption.read_auth(&mut auth)?;
                encryption.write_ack(&mut outgoing);
            }
            socket.write_all(&outgoing).context("write ack")?;
            return Ok(encryption);
        }
        Direction::Outgoing(peer) => {
            let mut encryption = ECIES::new_client(secret, B512::from_slice(peer.0.as_bytes()))?;
            encryption.write_auth(&mut outgoing);
            encryption
        }
        #[cfg(test)]
        Direction::LegacyOutgoing(peer) => {
            let mut encryption = ECIES::new_client(secret, B512::from_slice(peer.0.as_bytes()))?;
            encryption.write_legacy_auth(&mut outgoing);
            encryption
        }
    };

    socket.write_all(&outgoing).context("write auth")?;
    socket.read_exact(&mut prefix).context("read ack prefix")?;
    if let Some(ack) = read_legacy::<LEGACY_ACK_LEN>(socket, prefix)? {
        let mut legacy = ack;
        if encryption.read_legacy_ack(&mut legacy).is_err() {
            let mut ack = read_eip8(socket, &ack)?;
            encryption.read_ack(&mut ack)?;
        }
    } else {
        let mut ack = read_eip8(socket, &prefix)?;
        encryption.read_ack(&mut ack)?;
    }
    Ok(encryption)
}

fn read_legacy<const N: usize>(
    socket: &mut DeadlineIo<'_>,
    prefix: [u8; 2],
) -> Result<Option<[u8; N]>> {
    if prefix[0] != 4 {
        return Ok(None);
    }
    let mut data = [0; N];
    data[..2].copy_from_slice(&prefix);
    socket.read_exact(&mut data[2..])?;
    Ok(Some(data))
}

fn read_eip8(socket: &mut DeadlineIo<'_>, prefix: &[u8]) -> Result<Vec<u8>> {
    let size = usize::from(u16::from_be_bytes([prefix[0], prefix[1]]));
    ensure!(
        (ECIES_OVERHEAD..=AUTH_LIMIT).contains(&size),
        "invalid EIP-8 length {size}"
    );
    let mut message = vec![0; size + 2];
    message[..prefix.len()].copy_from_slice(prefix);
    socket.read_exact(&mut message[prefix.len()..])?;
    Ok(message)
}

fn hello(
    socket: &mut DeadlineIo<'_>,
    ingress: &mut FrameIngress,
    egress: &mut FrameEgress,
    local: NodeId,
    peer: NodeId,
    config: &SessionConfig<'_>,
) -> Result<(TarcapVersion, u32, bool)> {
    let mut hello = RlpStream::new_list(5);
    hello.append(&WIRE_VERSION).append(&config.client_name);
    hello.begin_list(config.versions.len());
    for version in config.versions {
        hello
            .begin_list(2)
            .append(&CAPABILITY)
            .append(&u32::from(*version));
    }
    hello
        .append(&config.listen_port)
        .append(&local.0.as_bytes());
    let hello = hello.out();
    ensure!(hello.len() < HELLO_LIMIT, "local Hello exceeds size limit");
    let mut message = Vec::with_capacity(1 + hello.len());
    message.push(0x80);
    message.extend_from_slice(&hello);
    write_frame(socket, egress, SINGLE_FRAME, &message)?;

    let (header, size) = read_header(socket, ingress)?;
    validate_hello_metadata(&header)?;
    let message = read_body(socket, ingress, size, HELLO_LIMIT)?;
    ensure!(matches!(message.first(), Some(0 | 0x80)), "expected Hello");
    let hello = Rlp::new(&message[1..]);
    ensure!(super::list_len(&hello)? >= 5, "invalid Hello field count");
    let wire_version: u32 = hello.val_at(0)?;
    ensure!(
        wire_version >= WIRE_VERSION - 1,
        "unsupported Hello version {wire_version}"
    );
    let client_name = hello.at(1)?.data().context("invalid Hello client name")?;
    hello
        .val_at::<u16>(3)
        .context("invalid Hello listen port")?;
    ensure!(
        hello.at(4)?.data()? == peer.0.as_bytes(),
        "Hello identity differs from authenticated peer"
    );

    let capabilities = hello.at(2)?;
    super::list_len(&capabilities)?;
    let mut shared = None;
    for capability in capabilities.iter() {
        ensure!(
            super::list_len(&capability)? == 2,
            "invalid capability field count"
        );
        if capability.at(0)?.data()? == CAPABILITY {
            let version: u32 = capability.val_at(1)?;
            for supported in config.versions.iter().copied() {
                if u32::from(supported) == version {
                    shared = shared.max(Some(supported));
                }
            }
        }
    }
    Ok((
        shared.context("no shared chain capability")?,
        wire_version,
        client_name == super::PERIOD_DAG_REPAIR_CLIENT.as_bytes(),
    ))
}
