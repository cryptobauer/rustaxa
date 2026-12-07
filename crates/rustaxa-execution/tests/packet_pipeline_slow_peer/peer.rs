use std::{
    io,
    net::TcpStream,
    os::fd::AsRawFd,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use bytes::Bytes;
use k256::ecdsa::SigningKey;
use rustaxa_execution::production_owner::{ProductionNodeKeys, socket_host::ProductionNetworkHost};
use rustaxa_network::{
    packet::PacketType,
    transport::{Message, Session, SessionConfig, SessionReader, SessionWriter, TarcapVersion},
};
use rustaxa_types::{ethereum::NodeId, keccak256};

use super::{VoteFixture, WAIT};

const OFFER_INTERVAL: Duration = Duration::from_micros(500);
pub(super) const READ_PAUSE: Duration = Duration::from_millis(100);
const PENDING_SYNC_BYTES: libc::c_int = 16 * 1024;

pub(super) struct Endpoint {
    reader: SessionReader,
    writer: SessionWriter,
    socket: TcpStream,
    pub(super) id: NodeId,
}

impl Endpoint {
    pub(super) fn connect(
        host: &ProductionNetworkHost,
        key: u8,
        version: TarcapVersion,
        status: &[u8],
    ) -> Result<Self> {
        Self::connect_with_receive_limit(host, key, version, status, version == TarcapVersion::V5)
    }

    pub(super) fn connect_with_receive_limit(
        host: &ProductionNetworkHost,
        key: u8,
        version: TarcapVersion,
        status: &[u8],
        limit_receive: bool,
    ) -> Result<Self> {
        let socket = TcpStream::connect(host.address())?;
        socket.set_read_timeout(Some(WAIT))?;
        if limit_receive {
            let capacity: libc::c_int = 512 * 1024;
            // SAFETY: the socket stays open and capacity has the SO_RCVBUF type.
            let result = unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_RCVBUF,
                    (&raw const capacity).cast(),
                    std::mem::size_of_val(&capacity) as libc::socklen_t,
                )
            };
            if result == -1 {
                return Err(io::Error::last_os_error().into());
            }
        }
        let peer = socket.try_clone()?;
        let local_secret = hex::encode([key; 32]).parse()?;
        let (info, reader, writer) = Session::connect(
            socket,
            local_secret,
            node_id(1)?,
            &SessionConfig {
                versions: &[version],
                ..SessionConfig::default()
            },
        )?
        .into_parts();
        ensure!(info.version == version, "Unexpected negotiated lane");
        let mut endpoint = Self {
            reader,
            writer,
            socket: peer,
            id: node_id(key)?,
        };
        endpoint
            .writer
            .send_packet(PacketType::StatusPacket, status)?;
        endpoint.receive(PacketType::StatusPacket)?;
        Ok(endpoint)
    }

    pub(super) fn send_vote(&mut self, vote: &VoteFixture) -> Result<()> {
        self.writer
            .send_packet(PacketType::VotePacket, &vote.packet)?;
        Ok(())
    }

    pub(super) fn send_transactions(&mut self, packet: &[u8]) -> Result<()> {
        self.writer
            .send_packet(PacketType::TransactionPacket, packet)?;
        Ok(())
    }

    pub(super) fn request_sync(&mut self) -> Result<()> {
        self.writer
            .send_packet(PacketType::GetPbftSyncPacket, &[0xc1, 0x80])?;
        Ok(())
    }

    pub(super) fn receive(&mut self, expected: PacketType) -> Result<(Instant, Bytes)> {
        let (received, _, payload) = self.receive_one_of(&[expected])?;
        Ok((received, payload))
    }

    pub(super) fn receive_one_of(
        &mut self,
        expected: &[PacketType],
    ) -> Result<(Instant, PacketType, Bytes)> {
        let deadline = Instant::now() + WAIT;
        loop {
            ensure!(
                Instant::now() < deadline,
                "Timed out waiting for {expected:?}"
            );
            let (message, _) = self.reader.receive()?;
            let received = Instant::now();
            match message {
                Message::Packet {
                    packet_type,
                    payload,
                } if expected.contains(&packet_type) => {
                    return Ok((received, packet_type, payload));
                }
                Message::Packet {
                    packet_type:
                        PacketType::StatusPacket
                        | PacketType::GetDagSyncPacket
                        | PacketType::GetNextVotesSyncPacket,
                    ..
                }
                | Message::Pong => {}
                Message::Ping => self.writer.send_pong()?,
                other => {
                    anyhow::bail!("Unexpected packet while waiting for {expected:?}: {other:?}")
                }
            }
        }
    }

    pub(super) fn sync_read_start(&self) -> Result<Instant> {
        Ok(self.wait_for_sync_bytes()?.0)
    }

    pub(super) fn wait_for_sync_bytes(&self) -> Result<(Instant, usize)> {
        let started = Instant::now();
        loop {
            let mut pending: libc::c_int = 0;
            // SAFETY: FIONREAD writes one libc::c_int to pending.
            let result =
                unsafe { libc::ioctl(self.socket.as_raw_fd(), libc::FIONREAD, &raw mut pending) };
            if result == -1 {
                return Err(io::Error::last_os_error().into());
            }
            let now = Instant::now();
            if pending >= PENDING_SYNC_BYTES {
                return Ok((now, usize::try_from(pending)?));
            }
            ensure!(now - started < WAIT, "Sync bytes did not arrive");
            thread::sleep(Duration::from_micros(100));
        }
    }
}

pub(super) fn node_id(key: u8) -> Result<NodeId> {
    let key = SigningKey::from_slice(&[key; 32])?;
    let point = key.verifying_key().to_sec1_point(false);
    Ok(NodeId::new(point.as_bytes()[1..].try_into()?))
}

pub(super) fn test_node_keys() -> Result<ProductionNodeKeys> {
    let public = node_id(1)?.0.0;
    let digest = keccak256(&public);
    ProductionNodeKeys::bind(
        &[rustaxa_config::SigningIdentity {
            wallet_index: 0,
            address: digest.0[12..].try_into()?,
            node_public_key: public,
            vrf_public_key: [0; 32],
        }],
        vec![zeroize::Zeroizing::new([1; 32])],
    )
}

pub(super) struct SyncReceipt {
    pub(super) offer: Instant,
    pub(super) pending: Instant,
    pub(super) read_start: Instant,
    pub(super) receipt: Instant,
    pub(super) payload: Bytes,
}

pub(super) fn run_group(
    sync: &mut Endpoint,
    source: &mut Endpoint,
    request: &[u8],
    votes: &[VoteFixture],
    slow: bool,
) -> Result<(SyncReceipt, Vec<Instant>)> {
    let offered = Instant::now();
    sync.writer
        .send_packet(PacketType::GetPbftSyncPacket, request)?;
    thread::scope(|scope| {
        let (send_ready, ready) = mpsc::sync_channel(1);
        let reader = scope.spawn(move || -> Result<SyncReceipt> {
            let pending = sync.sync_read_start()?;
            send_ready.send(pending)?;
            if slow {
                sleep_until(pending + READ_PAUSE);
            }
            let read_start = Instant::now();
            let (receipt, payload) = sync.receive(PacketType::PbftSyncPacket)?;
            Ok(SyncReceipt {
                offer: offered,
                pending,
                read_start,
                receipt,
                payload,
            })
        });
        let pending = ready.recv_timeout(WAIT)?;
        let mut offers = Vec::with_capacity(votes.len());
        for (index, vote) in votes.iter().enumerate() {
            sleep_until(pending + OFFER_INTERVAL * u32::try_from(index)?);
            offers.push(Instant::now());
            source
                .writer
                .send_packet(PacketType::VotePacket, &vote.packet)?;
        }
        Ok((reader.join().expect("Sync reader thread")?, offers))
    })
}

pub(super) fn sleep_until(deadline: Instant) {
    if let Some(wait) = deadline.checked_duration_since(Instant::now()) {
        thread::sleep(wait);
    }
}

pub(super) fn wait_for_peers(host: &ProductionNetworkHost, expected: usize) -> Result<()> {
    let start = Instant::now();
    while host.ready_peers() != expected {
        ensure!(
            start.elapsed() < WAIT,
            "Peers did not complete native status"
        );
        thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}
