//! Receives signed discovery datagrams and updates UDP endpoint proofs.

use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    io::{self, ErrorKind},
    net::SocketAddr,
    time::{Duration, Instant},
};

use rustaxa_types::ethereum::NodeId;

use super::codec::{self, MAX_PACKET_SIZE, PROTOCOL_VERSION, Packet, Payload};
use super::{
    Bond, Discovery, DiscoveryEndpoint, Probe, REQUEST_TTL, Route, WORK_LIMIT, expiration,
    unix_time,
};

const BOND_TTL: Duration = Duration::from_secs(12 * 60 * 60);
const FIND_TIMEOUT: Duration = Duration::from_millis(600);
const MAINTENANCE_INTERVAL: Duration = Duration::from_millis(100);
const NEIGHBOURS_PER_PACKET: usize = (MAX_PACKET_SIZE - 109) / 90;
const ENDPOINT_STATEMENT_TTL: Duration = Duration::from_secs(5 * 60);
const ENDPOINT_STATEMENTS_REQUIRED: usize = 10;

impl Discovery {
    /// Processes a bounded batch of datagrams and advances outstanding requests.
    ///
    /// Invalid, oversized, and expired datagrams are discarded. Returns local
    /// socket errors. Call regularly to exchange packets and refresh peers.
    pub fn poll(&mut self) -> io::Result<()> {
        self.poll_seeds();
        let now = Instant::now();
        let unix_time = unix_time()?;
        let mut datagram = [0; MAX_PACKET_SIZE + 1];
        for _ in 0..WORK_LIMIT {
            match self.socket.recv_from(&mut datagram) {
                Ok((size, source)) => {
                    if let Some(packet) = codec::decode(&datagram[..size])
                        && packet.sender != self.node
                        && packet.message.expires() >= unix_time
                    {
                        self.receive(packet, normalize(source), now, unix_time)?;
                    }
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }

        if self.maintain_at <= now {
            self.maintain(now, unix_time)?;
            self.maintain_at = now + MAINTENANCE_INTERVAL;
        }
        Ok(())
    }

    fn receive(
        &mut self,
        packet: Packet,
        source: SocketAddr,
        now: Instant,
        unix_time: u32,
    ) -> io::Result<()> {
        let sender = packet.sender;
        let expires = expiration(unix_time);
        match packet.message {
            Payload::Ping {
                version,
                chain_id,
                source: reported,
                ..
            } => {
                if version != PROTOCOL_VERSION || chain_id != self.chain_id {
                    self.reject(sender, source, now);
                    return Ok(());
                }

                let observed = DiscoveryEndpoint {
                    address: source.ip(),
                    udp_port: source.port(),
                    tcp_port: reported.tcp_port,
                };
                if !self.valid_endpoint(observed) {
                    return Ok(());
                }
                let mut advertised = observed;
                if reported.address.to_canonical() == observed.address && reported.udp_port != 0 {
                    advertised.udp_port = reported.udp_port;
                }
                let route = Route {
                    observed: source,
                    advertised,
                };
                if self.register_candidate(sender, route) || self.has_bond(sender, source, now) {
                    self.send(
                        source,
                        &Payload::Pong {
                            destination: observed,
                            echo: packet.hash,
                            expires,
                            sequence: None,
                        },
                    )?;
                }
            }
            Payload::Pong {
                destination, echo, ..
            } => {
                let Some(record) = self.records.get_mut(&sender) else {
                    return Ok(());
                };
                if record.candidate.observed != source
                    || !record
                        .probe
                        .as_ref()
                        .is_some_and(|probe| probe.hash == Some(echo) && probe.expires > now)
                {
                    return Ok(());
                }
                record.probe = None;
                record.bond = Some(Bond {
                    route: record.candidate,
                    expires: now + BOND_TTL,
                    find_sent: None,
                    endpoint_statement: Some((normalize(destination.udp_addr()), now)),
                });
                self.update_endpoint(now);
            }
            Payload::FindNode { target, .. } => {
                if !self.has_bond(sender, source, now) {
                    return Ok(());
                }
                let nearest = self.nearest(sender, target, now);
                for peers in nearest.chunks(NEIGHBOURS_PER_PACKET) {
                    self.send(
                        source,
                        &Payload::Neighbours {
                            peers: peers.to_vec(),
                            expires,
                        },
                    )?;
                }
            }
            Payload::Neighbours { peers, .. } => {
                if !self
                    .records
                    .get(&sender)
                    .and_then(|state| state.bond.as_ref())
                    .is_some_and(|bond| {
                        bond.route.observed == source
                            && bond.expires > now
                            && bond.find_sent.is_some_and(|sent| now - sent < FIND_TIMEOUT)
                    })
                {
                    return Ok(());
                }
                for peer in peers {
                    if !self.records.contains_key(&peer.node) && self.valid_peer(peer) {
                        self.register_candidate(peer.node, peer.endpoint.into());
                    }
                }
            }
        }
        Ok(())
    }

    fn reject(&mut self, node: NodeId, source: SocketAddr, now: Instant) {
        if let Entry::Occupied(mut entry) = self.records.entry(node) {
            let state = entry.get_mut();
            if state
                .bond
                .as_ref()
                .is_some_and(|bond| bond.route.observed == source)
            {
                state.bond = None;
            }
            if state.candidate.observed == source {
                if let Some(configured) = state.configured {
                    state.candidate = configured.into();
                } else if state.bond.is_none() {
                    entry.remove();
                    return;
                } else if let Some(bond) = &state.bond {
                    state.candidate = bond.route;
                }
                state.probe = Some(Probe {
                    hash: None,
                    expires: now + REQUEST_TTL,
                });
            }
        }
    }

    fn has_bond(&self, node: NodeId, source: SocketAddr, now: Instant) -> bool {
        self.records
            .get(&node)
            .and_then(|state| state.bond.as_ref())
            .is_some_and(|bond| bond.route.observed == source && bond.expires > now)
    }

    fn update_endpoint(&mut self, now: Instant) {
        if self.fixed_ip && self.fixed_udp_port {
            return;
        }
        let mut seen = HashSet::new();
        let mut counts = HashMap::<_, usize>::new();
        for record in self.records.values() {
            let Some(bond) = record.bond.as_ref().filter(|bond| bond.expires > now) else {
                continue;
            };
            let Some((endpoint, reported)) = bond.endpoint_statement else {
                continue;
            };
            if now - reported > ENDPOINT_STATEMENT_TTL
                || !self.valid_address(endpoint.ip())
                || endpoint.port() == 0
                || !seen.insert(bond.route.observed)
            {
                continue;
            }
            *counts.entry(endpoint).or_default() += 1;
        }
        if let Some((best, count)) = counts
            .into_iter()
            .max_by_key(|&(addr, count)| (count, addr))
            && count >= ENDPOINT_STATEMENTS_REQUIRED
        {
            if !self.fixed_ip {
                self.endpoint.address = best.ip();
            }
            if !self.fixed_udp_port {
                self.endpoint.udp_port = best.port();
            }
        }
    }
}

fn normalize(address: SocketAddr) -> SocketAddr {
    if let SocketAddr::V6(addr) = address
        && let Some(ip) = addr.ip().to_ipv4_mapped()
    {
        return SocketAddr::new(ip.into(), addr.port());
    }
    address
}
