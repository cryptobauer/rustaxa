//! Signed UDP peer discovery.
//!
//! A caller supplies the same static key as the TCP host and polls its socket.
//! Peer records become visible after a signed pong answers a live challenge on
//! the expected UDP address. Discovery creates no TCP sessions.

mod codec;
mod persistence;
mod receive;
mod seeds;
#[cfg(test)]
mod tests;

use std::{
    collections::{BinaryHeap, HashMap, HashSet, hash_map::Entry},
    io::{self, ErrorKind},
    net::{IpAddr, SocketAddr, UdpSocket},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use alloy_primitives::{B256, keccak256};
use rustaxa_types::ethereum::NodeId;
use secp256k1::{PublicKey, SecretKey};

use crate::transport::node_id;

#[cfg(test)]
use self::codec::Packet;
use self::codec::{MAX_PACKET_SIZE, PROTOCOL_VERSION, Payload};
pub use self::seeds::DiscoverySeed;
use self::seeds::SeedResolver;

const WORK_LIMIT: usize = 32;
const REQUEST_TTL_SECONDS: u32 = 60;
const REQUEST_TTL: Duration = Duration::from_secs(REQUEST_TTL_SECONDS as u64);
const CONFIGURED_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const LOOKUP_INTERVAL: Duration = Duration::from_millis(7200);
const LOOKUP_FANOUT: usize = 3;
const NEAREST_PEERS: usize = 16;

/// IP address and separate UDP discovery and TCP session ports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiscoveryEndpoint {
    /// Address used to advertise the node.
    pub address: IpAddr,
    /// Discovery port.
    pub udp_port: u16,
    /// TCP session port.
    pub tcp_port: u16,
}

impl DiscoveryEndpoint {
    /// Returns the UDP address represented by this endpoint.
    pub fn udp_addr(self) -> SocketAddr {
        SocketAddr::new(self.address, self.udp_port)
    }

    /// Returns the TCP address represented by this endpoint.
    pub fn tcp_addr(self) -> SocketAddr {
        SocketAddr::new(self.address, self.tcp_port)
    }
}

/// Node identity and advertised service addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiscoveryPeer {
    /// Public key of the remote node.
    pub node: NodeId,
    /// Address and ports to publish for this node.
    pub endpoint: DiscoveryEndpoint,
}

/// Discovery settings for a validator or a bootnode.
pub struct DiscoveryConfig {
    /// Local socket address. UDP port zero requests an available port.
    pub bind_addr: SocketAddr,
    /// Endpoint sent in local pings. An unspecified IP and UDP port zero
    /// use the bound values and can be updated by endpoint reports.
    pub advertised_endpoint: DiscoveryEndpoint,
    /// Chain ID carried in every ping.
    pub chain_id: u32,
    /// Admit loopback and private addresses, for example on a local network.
    pub allow_local_discovery: bool,
    /// Maximum total records, including seeds, pending probes, and proven peers.
    pub max_peers: usize,
    /// Initial discovery peers that stay eligible for retries.
    pub boot_peers: Vec<DiscoveryPeer>,
    /// Initial peers whose trust flag is available to the TCP consumer.
    pub trusted_peers: Vec<DiscoveryPeer>,
}

#[derive(Clone, Copy)]
struct Route {
    observed: SocketAddr,
    advertised: DiscoveryEndpoint,
}

impl From<DiscoveryEndpoint> for Route {
    fn from(mut advertised: DiscoveryEndpoint) -> Self {
        advertised.address = advertised.address.to_canonical();
        Self {
            observed: advertised.udp_addr(),
            advertised,
        }
    }
}

struct Probe {
    hash: Option<B256>,
    expires: Instant,
}

struct Bond {
    route: Route,
    expires: Instant,
    find_sent: Option<Instant>,
    endpoint_statement: Option<(SocketAddr, Instant)>,
}

struct PeerState {
    node_hash: B256,
    configured: Option<DiscoveryEndpoint>,
    trusted: bool,
    candidate: Route,
    probe: Option<Probe>,
    bond: Option<Bond>,
}

impl PeerState {
    fn new(node: NodeId, candidate: Route) -> Self {
        Self {
            node_hash: keccak256(node.0.as_bytes()),
            configured: None,
            trusted: false,
            candidate,
            probe: None,
            bond: None,
        }
    }
}

/// Owns one nonblocking UDP socket and its bounded endpoint proof state.
///
/// Drop the value to close the socket. Reuse the caller's persistent static
/// key across restarts to retain the same public identity.
pub struct Discovery {
    socket: UdpSocket,
    local_addr: SocketAddr,
    secret: SecretKey,
    node: NodeId,
    endpoint: DiscoveryEndpoint,
    fixed_ip: bool,
    fixed_udp_port: bool,
    chain_id: u32,
    allow_local: bool,
    max_peers: usize,
    records: HashMap<NodeId, PeerState>,
    seed_slots: HashSet<NodeId>,
    seed_resolver: Option<SeedResolver>,
    maintain_at: Instant,
    lookup_at: Instant,
}

impl Discovery {
    /// Binds discovery using the same byte-encoded static key as the TCP host.
    pub fn bind_with_key(config: DiscoveryConfig, key: [u8; 32]) -> io::Result<Self> {
        Self::bind_with_key_bytes(config, &key)
    }

    /// Binds discovery with a borrowed static key and retains the parsed key.
    /// An invalid key returns an `InvalidInput` error.
    pub fn bind_with_key_bytes(config: DiscoveryConfig, key: &[u8; 32]) -> io::Result<Self> {
        let secret = SecretKey::from_byte_array(key)
            .map_err(|_| invalid_config("invalid discovery secret key"))?;
        Self::bind(config, secret)
    }

    /// Binds the UDP socket and registers configured peers for endpoint proofs.
    ///
    /// Invalid endpoints, a zero limit, or more distinct seeds than the limit
    /// fail with `InvalidInput`. The same node in both lists uses the trusted
    /// endpoint and counts as one record.
    pub fn bind(config: DiscoveryConfig, secret: SecretKey) -> io::Result<Self> {
        if config.max_peers == 0 || config.advertised_endpoint.tcp_port == 0 {
            return Err(invalid_config("discovery needs a peer limit and TCP port"));
        }

        let socket = UdpSocket::bind(config.bind_addr)?;
        socket.set_nonblocking(true)?;
        let local_addr = socket.local_addr()?;
        let fixed_ip = !config.advertised_endpoint.address.is_unspecified();
        let fixed_udp_port = config.advertised_endpoint.udp_port != 0;
        let mut endpoint = config.advertised_endpoint;
        endpoint.address = endpoint.address.to_canonical();
        if !fixed_ip {
            endpoint.address = local_addr.ip();
        }
        if !fixed_udp_port {
            endpoint.udp_port = local_addr.port();
        }
        let now = Instant::now();
        let mut discovery = Self {
            socket,
            local_addr,
            secret,
            node: node_id(&secret),
            endpoint,
            fixed_ip,
            fixed_udp_port,
            chain_id: config.chain_id,
            allow_local: config.allow_local_discovery,
            max_peers: config.max_peers,
            records: HashMap::new(),
            seed_slots: HashSet::new(),
            seed_resolver: None,
            maintain_at: now,
            lookup_at: now,
        };
        if fixed_ip && !discovery.valid_address(endpoint.address) {
            return Err(invalid_config("invalid advertised discovery address"));
        }
        for (trusted, peers) in [(false, config.boot_peers), (true, config.trusted_peers)] {
            for peer in peers {
                if !discovery.valid_peer(peer)
                    || !discovery.register_candidate(peer.node, peer.endpoint.into(), false)
                {
                    return Err(invalid_config(
                        "invalid discovery peer or peer limit exceeded",
                    ));
                }
                let record = discovery.records.get_mut(&peer.node).unwrap();
                record.configured = Some(peer.endpoint);
                record.trusted = trusted;
            }
        }
        Ok(discovery)
    }

    /// Returns the bound UDP address and selected local port.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Returns the endpoint in outgoing pings.
    pub fn advertised_endpoint(&self) -> DiscoveryEndpoint {
        self.endpoint
    }

    /// Returns the local public key derived from the supplied static key.
    pub fn node_id(&self) -> NodeId {
        self.node
    }

    /// Returns peers whose endpoint proof is still valid.
    pub fn peers(&self) -> impl Iterator<Item = DiscoveryPeer> + '_ {
        let now = Instant::now();
        self.records.iter().filter_map(move |(&node, state)| {
            let bond = state.bond.as_ref().filter(|bond| bond.expires > now)?;
            Some(DiscoveryPeer {
                node,
                endpoint: bond.route.advertised,
            })
        })
    }

    /// Returns whether the caller explicitly configured this node as trusted.
    pub fn is_trusted(&self, node: NodeId) -> bool {
        self.records.get(&node).is_some_and(|peer| peer.trusted)
    }

    fn register_candidate(&mut self, node: NodeId, candidate: Route, signed_ping: bool) -> bool {
        let at_limit = self.records.len() >= self.max_peers
            || (self.seed_slots.len() >= self.max_peers - self.records.len()
                && !self.seed_slots.contains(&node)
                && self
                    .seed_slots
                    .iter()
                    .filter(|seed| !self.records.contains_key(seed))
                    .count()
                    >= self.max_peers - self.records.len());
        match self.records.entry(node) {
            Entry::Occupied(mut entry) => {
                let state = entry.get_mut();
                if state.candidate.observed == candidate.observed {
                    state.candidate = candidate;
                    if let Some(bond) = state.bond.as_mut()
                        && bond.route.observed == candidate.observed
                    {
                        bond.route = candidate;
                    }
                    true
                } else if state.probe.is_none()
                    || (signed_ping
                        && state.configured.is_none()
                        && state.bond.is_none()
                        && state
                            .probe
                            .as_ref()
                            .is_some_and(|probe| probe.hash.is_some()))
                {
                    // A signed Ping can redirect an unproven route. The new endpoint
                    // still has to answer a separate challenge before TCP can use it.
                    state.probe = None;
                    state.candidate = candidate;
                    true
                } else {
                    false
                }
            }
            Entry::Vacant(entry) if !at_limit => {
                entry.insert(PeerState::new(node, candidate));
                true
            }
            Entry::Vacant(_) => false,
        }
    }

    fn maintain(&mut self, now: Instant, unix_time: u32) -> io::Result<()> {
        self.records.retain(|_, state| {
            if state.bond.as_ref().is_some_and(|bond| bond.expires <= now) {
                state.bond = None;
            }
            if state
                .probe
                .as_ref()
                .is_some_and(|probe| probe.expires <= now)
            {
                state.probe = None;
                if let Some(configured) = state.configured {
                    state.candidate = configured.into();
                } else if let Some(bond) = &state.bond {
                    state.candidate = bond.route;
                } else {
                    return false;
                }
            }
            true
        });

        let expires = expiration(unix_time);
        let candidates: Vec<_> = self
            .records
            .iter()
            .filter(|(_, state)| {
                state.probe.is_none()
                    && !state
                        .bond
                        .as_ref()
                        .is_some_and(|bond| bond.route.observed == state.candidate.observed)
            })
            .take(WORK_LIMIT)
            .map(|(&node, state)| (node, state.candidate))
            .collect();
        for (node, candidate) in candidates {
            let hash = self.send(
                candidate.observed,
                &Payload::Ping {
                    version: PROTOCOL_VERSION,
                    chain_id: self.chain_id,
                    source: self.endpoint,
                    destination: candidate.advertised,
                    expires,
                    sequence: None,
                },
            )?;
            let state = self.records.get_mut(&node).unwrap();
            let timeout = if state.configured.is_some() {
                CONFIGURED_PROBE_TIMEOUT
            } else {
                REQUEST_TTL
            };
            state.probe = Some(Probe {
                hash,
                expires: now + timeout,
            });
        }

        if self.lookup_at <= now {
            self.lookup(now, expires)?;
        }
        Ok(())
    }

    fn lookup(&mut self, now: Instant, expires: u32) -> io::Result<()> {
        let mut next: Vec<_> = self
            .records
            .iter_mut()
            .filter_map(|(_, state)| state.bond.as_mut())
            .collect();
        next.sort_unstable_by_key(|bond| bond.find_sent);

        for bond in next.into_iter().take(LOOKUP_FANOUT) {
            if send_packet(
                &self.socket,
                self.local_addr,
                &self.secret,
                bond.route.observed,
                &Payload::FindNode {
                    target: self.node,
                    expires,
                },
            )?
            .is_some()
            {
                bond.find_sent = Some(now);
            }
        }
        self.lookup_at = now + LOOKUP_INTERVAL;
        Ok(())
    }

    fn nearest(&self, sender: NodeId, target: NodeId, now: Instant) -> Vec<DiscoveryPeer> {
        let target = keccak256(target.0.as_bytes());
        let mut nearest = BinaryHeap::with_capacity(NEAREST_PEERS + 1);
        for (&node, state) in &self.records {
            if node == sender || !state.bond.as_ref().is_some_and(|bond| bond.expires > now) {
                continue;
            }
            nearest.push((state.node_hash ^ target, node));
            if nearest.len() > NEAREST_PEERS {
                nearest.pop();
            }
        }
        nearest
            .into_sorted_vec()
            .into_iter()
            .filter_map(|(_, node)| {
                let bond = self.records[&node].bond.as_ref()?;
                Some(DiscoveryPeer {
                    node,
                    endpoint: bond.route.advertised,
                })
            })
            .collect()
    }

    fn valid_peer(&self, peer: DiscoveryPeer) -> bool {
        self.valid_node(peer.node) && self.valid_endpoint(peer.endpoint)
    }

    fn valid_node(&self, node: NodeId) -> bool {
        let mut public_key = [4; 65];
        public_key[1..].copy_from_slice(node.0.as_bytes());
        node != self.node && PublicKey::from_slice(&public_key).is_ok()
    }

    fn valid_endpoint(&self, endpoint: DiscoveryEndpoint) -> bool {
        endpoint.udp_port != 0 && endpoint.tcp_port != 0 && self.valid_address(endpoint.address)
    }

    fn valid_address(&self, address: IpAddr) -> bool {
        valid_address(address, self.allow_local, self.local_addr.is_ipv6())
    }

    fn send(&self, destination: SocketAddr, payload: &Payload) -> io::Result<Option<B256>> {
        send_packet(
            &self.socket,
            self.local_addr,
            &self.secret,
            destination,
            payload,
        )
    }
}

fn valid_address(address: IpAddr, allow_local: bool, listen_ipv6: bool) -> bool {
    let address = address.to_canonical();
    if address.is_unspecified() || address.is_multicast() {
        return false;
    }
    match address {
        IpAddr::V4(ip) => {
            !ip.is_broadcast()
                && (allow_local || !(ip.is_private() || ip.is_loopback() || ip.is_link_local()))
        }
        IpAddr::V6(ip) => {
            listen_ipv6
                && (allow_local
                    || !(ip.is_unique_local() || ip.is_loopback() || ip.is_unicast_link_local()))
        }
    }
}

fn invalid_config(message: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

fn unix_time() -> io::Result<u32> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs();
    u32::try_from(seconds).map_err(io::Error::other)
}

fn expiration(unix_time: u32) -> u32 {
    unix_time.saturating_add(REQUEST_TTL_SECONDS)
}

fn send_packet(
    socket: &UdpSocket,
    local_addr: SocketAddr,
    secret: &SecretKey,
    destination: SocketAddr,
    payload: &Payload,
) -> io::Result<Option<B256>> {
    let destination = match destination {
        SocketAddr::V4(addr) if local_addr.is_ipv6() => {
            SocketAddr::new(addr.ip().to_ipv6_mapped().into(), addr.port())
        }
        destination => destination,
    };
    let (packet, hash) = codec::encode(payload, secret);
    debug_assert!(packet.len() <= MAX_PACKET_SIZE);
    match socket.send_to(&packet, destination) {
        Ok(_) => Ok(Some(hash)),
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::WouldBlock
                    | ErrorKind::Interrupted
                    | ErrorKind::HostUnreachable
                    | ErrorKind::NetworkUnreachable
                    | ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}
