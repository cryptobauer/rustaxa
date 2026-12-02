//! Resolve configured discovery names away from the packet worker.

use std::{
    collections::HashSet,
    io,
    net::{IpAddr, ToSocketAddrs},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
    thread,
    time::Duration,
};

use rustaxa_types::ethereum::NodeId;

use super::{Discovery, DiscoveryEndpoint, DiscoveryPeer, PeerState, Route, invalid_config};

const RETRY_INTERVAL: Duration = Duration::from_secs(5);

/// A configured discovery identity and the address to resolve for its route.
pub struct DiscoverySeed {
    /// Public key expected in the signed UDP proof.
    pub node: NodeId,
    /// IP literal or hostname from the operator's configuration.
    pub address: String,
    /// Port used for discovery and TCP.
    pub port: u16,
    /// Whether the operator configured the node as trusted.
    pub trusted: bool,
}

impl DiscoverySeed {
    fn peer(&self, address: IpAddr) -> DiscoveryPeer {
        DiscoveryPeer {
            node: self.node,
            endpoint: DiscoveryEndpoint {
                address,
                udp_port: self.port,
                tcp_port: self.port,
            },
        }
    }
}

pub(super) struct SeedResolver {
    _stop: Sender<()>,
    resolved: Receiver<(DiscoveryPeer, bool)>,
}

impl SeedResolver {
    fn start(
        mut pending: Vec<DiscoverySeed>,
        log_failures: bool,
        retry_interval: Duration,
        resolve: impl Fn(&DiscoverySeed) -> Option<IpAddr> + Send + 'static,
    ) -> io::Result<Self> {
        let (stop, stopping) = mpsc::channel();
        let (results, resolved) = mpsc::sync_channel(pending.len());
        thread::Builder::new()
            .name("discovery-dns".into())
            .spawn(move || {
                let mut report = log_failures;
                loop {
                    pending.retain(|seed| {
                        if stopping.try_recv() == Err(TryRecvError::Disconnected) {
                            return false;
                        }
                        let address = resolve(seed);
                        if stopping.try_recv() == Err(TryRecvError::Disconnected) {
                            return false;
                        }
                        if let Some(address) = address {
                            tracing::debug!(target: "rustaxa::network", event = "discovery_seed_resolved",
                                seed = %seed.address, seed_port = seed.port, resolved_address = %address,
                                "Resolved discovery seed");
                            let _ = results.send((seed.peer(address), seed.trusted));
                            return false;
                        }
                        if report {
                            tracing::debug!(target: "rustaxa::network", event = "discovery_seed_unresolved",
                                seed = %seed.address, seed_port = seed.port, "Discovery seed has no usable address");
                        }
                        true
                    });
                    if pending.is_empty()
                        || stopping.recv_timeout(retry_interval) != Err(RecvTimeoutError::Timeout)
                    {
                        break;
                    }
                    report = false;
                }
            })?;
        Ok(Self {
            _stop: stop,
            resolved,
        })
    }
}

impl Discovery {
    /// Adds configured routes and starts looking up hostnames once per seed per
    /// retry interval until they resolve. Call once, before loading a cache or
    /// polling. Invalid literal routes, identities, ports, and seed counts
    /// fail with `InvalidInput`. Resolved routes still need signed UDP proofs.
    ///
    /// Dropping discovery stops retries. An in-flight OS lookup may finish on
    /// the background thread without keeping the discovery socket open.
    pub fn with_seed_resolution(
        mut self,
        seeds: Vec<DiscoverySeed>,
        log_failures: bool,
    ) -> io::Result<Self> {
        let listen_ipv6 = self.local_addr.is_ipv6();
        let allow_local = self.allow_local;
        let mut pending = Vec::new();
        for seed in seeds {
            let route = seed.address.parse::<IpAddr>().ok();
            if route.is_some_and(|address| address.is_ipv6() != listen_ipv6) {
                continue;
            }
            if !self.valid_node(seed.node) || seed.port == 0 {
                return Err(invalid_config("invalid discovery seed identity or port"));
            }
            if let Some(address) = route {
                let peer = seed.peer(address);
                if !self.valid_endpoint(peer.endpoint) {
                    return Err(invalid_config("invalid discovery seed endpoint"));
                }
                if self.configure_seed(peer, seed.trusted) {
                    tracing::debug!(target: "rustaxa::network", event = "discovery_seed_configured",
                        seed = %seed.address, seed_port = seed.port, "Configured discovery seed");
                }
            } else {
                pending.push(seed);
            }
        }

        self.seed_slots = pending.iter().map(|seed| seed.node).collect::<HashSet<_>>();
        if self.records.len()
            + self
                .seed_slots
                .iter()
                .filter(|node| !self.records.contains_key(node))
                .count()
            > self.max_peers
        {
            return Err(invalid_config("discovery seed limit exceeded"));
        }
        if !pending.is_empty() {
            self.seed_resolver = Some(SeedResolver::start(
                pending,
                log_failures,
                RETRY_INTERVAL,
                move |seed| {
                    (seed.address.as_str(), seed.port)
                        .to_socket_addrs()
                        .ok()?
                        .map(|address| address.ip())
                        .find(|address| {
                            address.is_ipv6() == listen_ipv6
                                && super::valid_address(*address, allow_local, listen_ipv6)
                        })
                },
            )?);
        }
        Ok(self)
    }

    pub(super) fn poll_seeds(&mut self) {
        for _ in 0..super::WORK_LIMIT {
            let Some(resolver) = &self.seed_resolver else {
                break;
            };
            match resolver.resolved.try_recv() {
                Ok((peer, trusted)) => {
                    self.configure_seed(peer, trusted);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.seed_resolver = None;
                    self.seed_slots.clear();
                    break;
                }
            }
        }
    }

    fn configure_seed(&mut self, peer: DiscoveryPeer, trusted: bool) -> bool {
        let route = Route::from(peer.endpoint);
        let record = self
            .records
            .entry(peer.node)
            .or_insert_with(|| PeerState::new(peer.node, route));
        if record.trusted && !trusted {
            return false;
        }
        if record.candidate.observed != route.observed {
            record.probe = None;
        }
        record.candidate = route;
        record.configured = Some(route.advertised);
        record.trusted = trusted;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::node_id;
    use secp256k1::SecretKey;
    use std::{
        net::Ipv4Addr,
        sync::atomic::{AtomicUsize, Ordering},
    };

    fn seed() -> DiscoverySeed {
        DiscoverySeed {
            node: node_id(&SecretKey::from_byte_array(&[1; 32]).unwrap()),
            address: "seed.example".into(),
            port: 31444,
            trusted: true,
        }
    }

    #[test]
    fn retries_unresolved_seed_and_delivers_it_once() {
        let seed = seed();
        let expected = (seed.peer(Ipv4Addr::LOCALHOST.into()), seed.trusted);
        let attempts = AtomicUsize::new(0);
        let resolver =
            SeedResolver::start(vec![seed], false, Duration::from_millis(10), move |_| {
                (attempts.fetch_add(1, Ordering::Relaxed) == 1).then(|| Ipv4Addr::LOCALHOST.into())
            })
            .unwrap();
        assert_eq!(
            resolver.resolved.recv_timeout(Duration::from_secs(2)),
            Ok(expected)
        );
        assert_eq!(
            resolver.resolved.recv_timeout(Duration::from_secs(2)),
            Err(RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn stopping_resolver_cancels_queued_work_during_a_lookup() {
        let (attempted, attempts) = mpsc::channel();
        let (release, blocked) = mpsc::channel::<()>();
        let resolver = SeedResolver::start(
            vec![seed(), seed()],
            false,
            Duration::from_millis(10),
            move |_| {
                attempted.send(()).unwrap();
                let _ = blocked.recv();
                None
            },
        )
        .unwrap();
        assert_eq!(attempts.recv_timeout(Duration::from_secs(2)), Ok(()));
        drop(resolver);
        drop(release);
        assert_eq!(
            attempts.recv_timeout(Duration::from_secs(2)),
            Err(RecvTimeoutError::Disconnected)
        );
    }
}
