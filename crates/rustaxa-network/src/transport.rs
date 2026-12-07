//! Authenticated TCP sessions for tarcap v5 and v6.

mod framing;
mod handshake;
mod socket;

#[cfg(test)]
mod tests;

use std::io;
use std::net::{Shutdown, TcpStream};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use reth_ecies::algorithm::{FrameEgress, FrameIngress};
use rlp::{Rlp, RlpStream};
use rustaxa_types::ethereum::NodeId;
use secp256k1::{PublicKey, SECP256K1, SecretKey};

use crate::packet::PacketType;

use self::framing::{read_packet, write_packet};
use self::handshake::Direction;
use self::socket::DeadlineIo;

/// Largest decoded fragment size. An exact multiple uses an empty final fragment.
pub const FRAME_LIMIT: usize = 15 * 1024 * 1024;
/// Largest complete packet, including its wire message ID.
pub const PACKET_LIMIT: usize = 64 * 1024 * 1024 + 1;
/// First wire message ID assigned to the sole advertised capability, tarcap.
pub const CAPABILITY_OFFSET: u8 = 0x10;

/// Supported versions of the tarcap capability.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
#[repr(u32)]
pub enum TarcapVersion {
    /// Legacy v5 packet format.
    V5 = 5,
    /// Current v6 packet format.
    V6 = 6,
}

impl From<TarcapVersion> for u32 {
    fn from(version: TarcapVersion) -> Self {
        version as Self
    }
}

/// Options for an authenticated TCP session.
pub struct SessionConfig<'a> {
    /// Local tarcap versions. Supply one or both, without duplicates.
    pub versions: &'a [TarcapVersion],
    /// Client name advertised during Hello.
    pub client_name: &'a str,
    /// Local listening port advertised during Hello. Zero means no inbound port.
    pub listen_port: u16,
    /// Maximum time for auth, ack, and Hello together.
    pub handshake_timeout: Duration,
    /// Packet I/O time limit. A receive starts when the first bytes arrive.
    pub packet_timeout: Duration,
}

const PERIOD_DAG_REPAIR_CLIENT: &str = "rustaxa/period-dag-repair";

impl Default for SessionConfig<'_> {
    fn default() -> Self {
        Self {
            versions: &[TarcapVersion::V5, TarcapVersion::V6],
            client_name: PERIOD_DAG_REPAIR_CLIENT,
            listen_port: 0,
            handshake_timeout: Duration::from_secs(10),
            packet_timeout: Duration::from_secs(10),
        }
    }
}

/// Node public identity derived from an RLPx static secret key.
pub fn node_id(secret: &SecretKey) -> NodeId {
    let public = PublicKey::from_secret_key(SECP256K1, secret).serialize_uncompressed();
    NodeId::new(public[1..].try_into().expect("64 public key bytes"))
}

/// Authenticated remote peer and the highest shared capability version.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionInfo {
    /// Remote identity from the auth exchange, verified against Hello.
    pub peer: NodeId,
    /// Negotiated packet format for each direction.
    pub version: TarcapVersion,
    /// First tarcap wire message ID.
    pub capability_offset: u8,
    /// Base protocol version announced in the authenticated Hello.
    pub peer_wire_version: u32,
    /// Peer advertised a DAG repair cooldown scoped to each finalized period.
    pub peer_supports_period_dag_repair: bool,
    /// Remote TCP address of the authenticated socket.
    pub remote_addr: std::net::SocketAddr,
}

/// Count of frames that carried a packet, including any empty end fragment.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FrameStats {
    /// Total frame count.
    pub frames: usize,
    /// Number of frames with LZ4 data.
    pub compressed: usize,
}

/// One authenticated packet or base protocol control message.
#[derive(Debug, PartialEq, Eq)]
pub enum Message {
    /// A tarcap packet with its message ID removed.
    Packet {
        /// Capability-relative message ID.
        packet_type: PacketType,
        /// Owned RLP bytes for the packet handler.
        payload: Bytes,
    },
    /// The caller should reply with Pong on this session.
    Ping,
    /// Reply to a local Ping.
    Pong,
    /// The remote peer requested that the session close.
    Disconnect {
        /// Base protocol disconnect reason code.
        reason: u8,
    },
}

/// A TCP connection that has completed RLPx authentication and Hello.
pub struct Session {
    info: SessionInfo,
    reader: SessionReader,
    writer: SessionWriter,
}

impl Session {
    /// Initiate EIP-8 on an already connected socket with the expected peer key.
    /// An authentication, Hello, or I/O error closes the socket.
    pub fn connect(
        socket: TcpStream,
        secret: SecretKey,
        peer: NodeId,
        config: &SessionConfig<'_>,
    ) -> Result<Self> {
        Self::establish(socket, secret, Direction::Outgoing(peer), config)
    }

    /// Accept RLPx on an inbound socket. Replies use the same auth format as the
    /// initiator, including fixed-size legacy auth and ack for Aleth.
    /// An authentication, Hello, or I/O error closes the socket.
    pub fn accept(
        socket: TcpStream,
        secret: SecretKey,
        config: &SessionConfig<'_>,
    ) -> Result<Self> {
        Self::establish(socket, secret, Direction::Incoming, config)
    }

    fn establish(
        mut socket: TcpStream,
        secret: SecretKey,
        direction: Direction,
        config: &SessionConfig<'_>,
    ) -> Result<Self> {
        let result = (|| {
            ensure!(
                matches!(config.versions, [_])
                    || matches!(config.versions, [first, second] if first != second),
                "supply one or two distinct tarcap versions"
            );
            ensure!(
                config.client_name.len() < handshake::HELLO_LIMIT,
                "local client name exceeds Hello limit"
            );
            ensure!(
                !config.handshake_timeout.is_zero(),
                "invalid handshake timeout"
            );
            ensure!(!config.packet_timeout.is_zero(), "invalid packet timeout");
            let idle_timeout = socket.read_timeout()?;
            let (info, ingress, egress) =
                handshake::negotiate(&mut socket, secret, direction, config)?;
            // Disable Nagle's algorithm to reduce latency for small consensus packets.
            if let Err(error) = socket.set_nodelay(true) {
                tracing::debug!(%error, "Could not set TCP_NODELAY");
            }
            let writer_socket = socket.try_clone()?;
            // Move the original handle only after every operation that can fail.
            Ok((info, ingress, egress, writer_socket, idle_timeout))
        })();
        let (info, ingress, egress, writer_socket, idle_timeout) = match result {
            Ok(ready) => ready,
            Err(error) => {
                let _ = socket.shutdown(Shutdown::Both);
                return Err(error);
            }
        };

        Ok(Self {
            info,
            reader: SessionReader {
                socket,
                ingress,
                idle_timeout,
                packet_timeout: config.packet_timeout,
            },
            writer: SessionWriter {
                socket: writer_socket,
                egress,
                packet_timeout: config.packet_timeout,
            },
        })
    }

    /// Move the session metadata and independently owned cipher states to the
    /// caller. The halves can run concurrently without a lock.
    pub fn into_parts(self) -> (SessionInfo, SessionReader, SessionWriter) {
        (self.info, self.reader, self.writer)
    }
}

/// Read half of one negotiated session. Dropping it closes both directions.
pub struct SessionReader {
    socket: TcpStream,
    ingress: FrameIngress,
    idle_timeout: Option<Duration>,
    packet_timeout: Duration,
}

impl SessionReader {
    /// Read and validate one message. An invalid frame, timeout, or I/O error
    /// closes the session. The returned RLP bytes have no copy on single frames.
    pub fn receive(&mut self) -> Result<(Message, FrameStats)> {
        let result = (|| {
            self.socket.set_read_timeout(self.idle_timeout)?;
            let mut socket = DeadlineIo::after_first_read(&mut self.socket, self.packet_timeout);
            let (packet, stats) = read_packet(&mut socket, &mut self.ingress)?;
            Ok((decode_message(packet)?, stats))
        })();
        if result.is_err() || matches!(result, Ok((Message::Disconnect { .. }, _))) {
            let _ = self.close();
        }
        result
    }

    /// Close both directions, including a concurrent write on the other half.
    pub fn close(&self) -> io::Result<()> {
        self.socket.shutdown(Shutdown::Both)
    }
}

impl Drop for SessionReader {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

/// Write half of one negotiated session. Dropping it closes both directions.
pub struct SessionWriter {
    socket: TcpStream,
    egress: FrameEgress,
    packet_timeout: Duration,
}

/// Observed result of one local packet writer call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketWriteOutcome {
    /// Validation rejected the packet before any socket I/O.
    Rejected,
    /// The local write operation failed.
    Failed,
    /// The local writer completed the packet.
    Written,
    /// The in-memory benchmark writer accepted the complete packet.
    #[cfg(feature = "packet_pipeline_bench")]
    MemoryAccepted,
    /// The in-memory benchmark writer failed.
    #[cfg(feature = "packet_pipeline_bench")]
    MemoryFailed,
}

impl SessionWriter {
    /// Write a capability-relative message ID and one complete RLP payload. Invalid
    /// outbound data returns an error before writing. I/O errors close the session.
    pub fn send_packet(&mut self, packet_type: PacketType, payload: &[u8]) -> Result<FrameStats> {
        self.send_packet_with_status(packet_type, payload).1
    }

    pub(crate) fn send_packet_with_status(
        &mut self,
        packet_type: PacketType,
        payload: &[u8],
    ) -> (PacketWriteOutcome, Result<FrameStats>) {
        let relative_id = match validate_outbound_packet(packet_type, payload) {
            Ok(relative_id) => relative_id,
            Err(error) => return (PacketWriteOutcome::Rejected, Err(error)),
        };
        let result = self.send(CAPABILITY_OFFSET + relative_id, payload);
        let outcome = if result.is_ok() {
            PacketWriteOutcome::Written
        } else {
            PacketWriteOutcome::Failed
        };
        (outcome, result)
    }

    /// Send a base protocol Ping. An I/O error closes the session.
    pub fn send_ping(&mut self) -> Result<()> {
        self.send(0x02, &[0xc0]).map(|_| ())
    }

    /// Reply to a base protocol Ping. An I/O error closes the session.
    pub fn send_pong(&mut self) -> Result<()> {
        self.send(0x03, &[0xc0]).map(|_| ())
    }

    /// Send a disconnect reason and close both directions of the session.
    pub fn send_disconnect(&mut self, reason: u8) -> Result<()> {
        let mut payload = RlpStream::new_list(1);
        payload.append(&reason);
        self.send(0x01, &payload.out())?;
        self.close()?;
        Ok(())
    }

    fn send(&mut self, id: u8, payload: &[u8]) -> Result<FrameStats> {
        let result = (|| {
            let mut socket = DeadlineIo::new(&mut self.socket, self.packet_timeout)?;
            write_packet(&mut socket, &mut self.egress, id, payload)
        })();
        if result.is_err() {
            let _ = self.close();
        }
        result
    }

    /// Close both directions, including a concurrent read on the other half.
    pub fn close(&self) -> io::Result<()> {
        self.socket.shutdown(Shutdown::Both)
    }
}

impl Drop for SessionWriter {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

pub(crate) fn validate_outbound_packet(packet_type: PacketType, payload: &[u8]) -> Result<u8> {
    let relative_id = u8::from(packet_type);
    ensure!(
        relative_id < u8::from(PacketType::PacketCount),
        "unsupported tarcap message ID"
    );
    ensure!(payload.len() < PACKET_LIMIT, "packet exceeds size limit");
    check_envelope(payload)?;
    Ok(relative_id)
}

fn decode_message(packet: Bytes) -> Result<Message> {
    let id = packet[0];
    let payload = packet.slice(1..);
    check_envelope(&payload)?;
    let message = match id {
        0x01 => {
            let body = Rlp::new(&payload);
            Message::Disconnect {
                reason: body.val_at(0)?,
            }
        }
        0x02 => Message::Ping,
        0x03 => Message::Pong,
        id if (CAPABILITY_OFFSET..CAPABILITY_OFFSET + u8::from(PacketType::PacketCount))
            .contains(&id) =>
        {
            Message::Packet {
                packet_type: PacketType::try_from(id - CAPABILITY_OFFSET)?,
                payload,
            }
        }
        _ => anyhow::bail!("unsupported wire message ID {id}"),
    };
    Ok(message)
}

fn check_envelope(bytes: &[u8]) -> Result<()> {
    ensure!(
        item_len(bytes)? == bytes.len(),
        "incomplete RLP envelope or trailing bytes"
    );
    Ok(())
}

fn item_len(bytes: &[u8]) -> Result<usize> {
    ensure!(
        !matches!(bytes, [0x81, byte, ..] if *byte < 0x80),
        "non-canonical RLP byte"
    );
    Ok(Rlp::new(bytes).payload_info()?.total())
}

fn list_len(rlp: &Rlp<'_>) -> Result<usize> {
    ensure!(rlp.is_list(), "expected RLP list");
    let info = rlp.payload_info()?;
    ensure!(
        info.total() == rlp.as_raw().len(),
        "incorrect RLP list size"
    );
    let mut rest = &rlp.as_raw()[info.header_len..];
    let mut count = 0;
    while !rest.is_empty() {
        let len = item_len(rest).context("invalid or incomplete RLP item")?;
        rest = &rest[len..];
        count += 1;
    }
    Ok(count)
}
