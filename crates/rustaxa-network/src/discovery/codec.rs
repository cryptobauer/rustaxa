//! Wire format for signed discovery datagrams.
//!
//! The authenticated packet layout follows Reth discv4 v1.8.3
//! (42197415102b7a20be42e4fe919f024b81ceb55b). The Taraxa ping has a
//! chain ID between the protocol version and the source endpoint.

#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use alloy_primitives::{B256, keccak256};
use rlp::{DecoderError, Rlp, RlpStream};
use rustaxa_types::ethereum::NodeId;
use secp256k1::{
    Message, SECP256K1, SecretKey,
    ecdsa::{RecoverableSignature, RecoveryId},
};

use super::{DiscoveryEndpoint, DiscoveryPeer};

pub(super) const MAX_PACKET_SIZE: usize = 1280;
pub(super) const PROTOCOL_VERSION: u32 = 1029;
const HASH_END: usize = 32;
const SIGNATURE_END: usize = 96;
const TYPE_OFFSET: usize = 97;
const BODY_OFFSET: usize = 98;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Packet {
    pub sender: NodeId,
    pub hash: B256,
    pub message: Payload,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Payload {
    Ping {
        version: u32,
        chain_id: u32,
        source: DiscoveryEndpoint,
        destination: DiscoveryEndpoint,
        expires: u32,
        sequence: Option<u64>,
    },
    Pong {
        destination: DiscoveryEndpoint,
        echo: B256,
        expires: u32,
        sequence: Option<u64>,
    },
    FindNode {
        target: NodeId,
        expires: u32,
    },
    Neighbours {
        peers: Vec<DiscoveryPeer>,
        expires: u32,
    },
}

impl Payload {
    pub fn expires(&self) -> u32 {
        match self {
            Self::Ping { expires, .. }
            | Self::Pong { expires, .. }
            | Self::FindNode { expires, .. }
            | Self::Neighbours { expires, .. } => *expires,
        }
    }

    fn encode_body(&self) -> (u8, RlpStream) {
        match self {
            Self::Ping {
                version,
                chain_id,
                source,
                destination,
                expires,
                sequence,
            } => {
                let mut body = RlpStream::new_list(5 + usize::from(sequence.is_some()));
                body.append(version);
                body.append(chain_id);
                body.begin_list(3);
                append_endpoint(&mut body, source);
                body.begin_list(3);
                append_endpoint(&mut body, destination);
                body.append(expires);
                if let Some(sequence) = sequence {
                    body.append(sequence);
                }
                (1, body)
            }
            Self::Pong {
                destination,
                echo,
                expires,
                sequence,
            } => {
                let mut body = RlpStream::new_list(3 + usize::from(sequence.is_some()));
                body.begin_list(3);
                append_endpoint(&mut body, destination);
                body.append(&echo.as_slice());
                body.append(expires);
                if let Some(sequence) = sequence {
                    body.append(sequence);
                }
                (2, body)
            }
            Self::FindNode { target, expires } => {
                let mut body = RlpStream::new_list(2);
                body.append(&target.0.as_bytes());
                body.append(expires);
                (3, body)
            }
            Self::Neighbours { peers, expires } => {
                let mut body = RlpStream::new_list(2);
                body.begin_list(peers.len());
                for peer in peers {
                    body.begin_list(4);
                    append_endpoint(&mut body, &peer.endpoint);
                    body.append(&peer.node.0.as_bytes());
                }
                body.append(expires);
                (4, body)
            }
        }
    }

    fn decode_body(kind: u8, body: Rlp<'_>) -> Result<Self, DecoderError> {
        Ok(match kind {
            1 => Self::Ping {
                version: body.val_at(0)?,
                chain_id: body.val_at(1)?,
                source: decode_endpoint(&body.at(2)?)?,
                destination: decode_endpoint(&body.at(3)?)?,
                expires: body.val_at(4)?,
                sequence: body.val_at(5).ok(),
            },
            2 => Self::Pong {
                destination: decode_endpoint(&body.at(0)?)?,
                echo: B256::new(decode_fixed(&body.at(1)?)?),
                expires: body.val_at(2)?,
                sequence: body.val_at(3).ok(),
            },
            3 => Self::FindNode {
                target: NodeId::new(decode_fixed(&body.at(0)?)?),
                expires: body.val_at(1)?,
            },
            4 => {
                let records = body.at(0)?;
                let mut records = list_payload(&records)?;
                let mut peers = Vec::new();
                while !records.is_empty() {
                    let size = Rlp::new(records).payload_info()?.total();
                    let (record, remaining) = records.split_at(size);
                    let record = Rlp::new(record);
                    peers.push(DiscoveryPeer {
                        node: NodeId::new(decode_fixed(&record.at(3)?)?),
                        endpoint: decode_endpoint(&record)?,
                    });
                    records = remaining;
                }
                Self::Neighbours {
                    peers,
                    expires: body.val_at(1)?,
                }
            }
            _ => return Err(DecoderError::Custom("unknown discovery packet type")),
        })
    }
}

/// Splits the nearest peers in order into at most 13 records per signed reply.
pub(super) fn neighbour_batches(
    mut peers: &[DiscoveryPeer],
) -> impl Iterator<Item = &[DiscoveryPeer]> {
    std::iter::from_fn(move || {
        if peers.is_empty() {
            return None;
        }
        // The two RLP lists need at most three prefix bytes each. Expiry needs five.
        let mut size = BODY_OFFSET + 3 + 3 + 5;
        let count = peers
            .iter()
            .take(13)
            .take_while(|peer| {
                // Two list-prefix bytes, an RLP address, two ports, and a public key.
                let address_size = if peer.endpoint.address.is_ipv4() {
                    5
                } else {
                    17
                };
                size += 2 + address_size + 3 + 3 + 66;
                size <= MAX_PACKET_SIZE
            })
            .count();
        let (batch, rest) = peers.split_at(count);
        peers = rest;
        Some(batch)
    })
}

/// Sign and hash the encoded packet. Reply correlation uses this outer hash.
pub(super) fn encode(message: &Payload, secret: &SecretKey) -> (Vec<u8>, B256) {
    let (kind, body) = message.encode_body();
    let body = body.out();
    sign(kind, &body, secret)
}

fn sign(kind: u8, body: &[u8], secret: &SecretKey) -> (Vec<u8>, B256) {
    let mut packet = Vec::with_capacity(BODY_OFFSET + body.len());
    packet.resize(TYPE_OFFSET, 0);
    packet.push(kind);
    packet.extend_from_slice(body);

    let digest = Message::from_digest(keccak256(&packet[TYPE_OFFSET..]).0);
    let (recovery_id, signature) = SECP256K1
        .sign_ecdsa_recoverable(&digest, secret)
        .serialize_compact();
    packet[HASH_END..SIGNATURE_END].copy_from_slice(&signature);
    packet[SIGNATURE_END] =
        u8::try_from(i32::from(recovery_id)).expect("recovery ID fits two bits");

    let hash = keccak256(&packet[HASH_END..]);
    packet[..HASH_END].copy_from_slice(hash.as_slice());
    (packet, hash)
}

/// Check the packet hash before recovering the sender and decoding its RLP list.
pub(super) fn decode(packet: &[u8]) -> Option<Packet> {
    if !(BODY_OFFSET + 1..=MAX_PACKET_SIZE).contains(&packet.len()) {
        return None;
    }
    let hash = keccak256(&packet[HASH_END..]);
    if packet[..HASH_END] != hash.0 {
        return None;
    }

    let recovery_id = RecoveryId::try_from(i32::from(packet[SIGNATURE_END])).ok()?;
    let signature =
        RecoverableSignature::from_compact(&packet[HASH_END..SIGNATURE_END], recovery_id).ok()?;
    let digest = Message::from_digest(keccak256(&packet[TYPE_OFFSET..]).0);
    let sender = SECP256K1.recover_ecdsa(&digest, &signature).ok()?;
    let sender = NodeId::new(sender.serialize_uncompressed()[1..].try_into().ok()?);

    let body = Rlp::new(&packet[BODY_OFFSET..]);
    let size = body.payload_info().ok()?.total();
    let body = Rlp::new(&body.as_raw()[..size]);
    if !body.is_list() {
        return None;
    }

    Some(Packet {
        sender,
        hash,
        message: Payload::decode_body(packet[TYPE_OFFSET], body).ok()?,
    })
}

fn append_endpoint(body: &mut RlpStream, endpoint: &DiscoveryEndpoint) {
    match endpoint.address {
        IpAddr::V4(address) => body.append(&address.octets().as_slice()),
        IpAddr::V6(address) => body.append(&address.octets().as_slice()),
    };
    body.append(&endpoint.udp_port);
    body.append(&endpoint.tcp_port);
}

fn decode_endpoint(body: &Rlp<'_>) -> Result<DiscoveryEndpoint, DecoderError> {
    let address = match field_data(&body.at(0)?)? {
        [] => Ipv4Addr::UNSPECIFIED.into(),
        [a, b, c, d] => Ipv4Addr::new(*a, *b, *c, *d).into(),
        ip => Ipv6Addr::from(
            <[u8; 16]>::try_from(ip)
                .map_err(|_| DecoderError::Custom("invalid discovery IP address"))?,
        )
        .into(),
    };
    Ok(DiscoveryEndpoint {
        address,
        udp_port: body.val_at(1)?,
        tcp_port: body.val_at(2)?,
    })
}

fn decode_fixed<const N: usize>(item: &Rlp<'_>) -> Result<[u8; N], DecoderError> {
    field_data(item)?
        .try_into()
        .map_err(|_| DecoderError::Custom("invalid discovery field length"))
}

fn field_data<'a>(item: &Rlp<'a>) -> Result<&'a [u8], DecoderError> {
    if !item.is_data() {
        return Err(DecoderError::RlpExpectedToBeData);
    }
    item.data()
}

fn list_payload<'a>(item: &Rlp<'a>) -> Result<&'a [u8], DecoderError> {
    if !item.is_list() {
        return Err(DecoderError::RlpExpectedToBeList);
    }
    item.data()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_signed_oversized_rlp_length() {
        let key = SecretKey::from_byte_array(&[1; 32]).unwrap();
        let (packet, _) = sign(1, &[0xff; 9], &key);
        assert!(decode(&packet).is_none());
    }
}
