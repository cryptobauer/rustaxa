//! Versioned cache of UDP routes with live endpoint proofs at the time of save.
//!
//! The header contains the format version, chain ID, and local public key.
//! Each record contains the remote public key, IP address, observed UDP port,
//! and advertised UDP and TCP ports.

use std::{
    fs::{self, File},
    io::{self, ErrorKind, Read, Write},
    net::{IpAddr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

use rustaxa_types::ethereum::NodeId;

use super::{Discovery, DiscoveryEndpoint, DiscoveryPeer, Route};

const MAGIC: &[u8; 8] = b"RXPEERS\x01";
const HEADER_SIZE: usize = 8 + 4 + 64;
const RECORD_SIZE: usize = 64 + 16 + 2 + 2 + 2;
const MAX_RECORDS: usize = 4096;
const MAX_FILE_SIZE: usize = HEADER_SIZE + MAX_RECORDS * RECORD_SIZE;
static NEXT_TEMP_FILE: AtomicU64 = AtomicU64::new(0);

impl Discovery {
    /// Loads cached UDP routes as untrusted candidates and returns the count added.
    ///
    /// Configured peers and existing records take precedence. A cached candidate
    /// needs a new endpoint proof before it appears in [Self::peers]. A missing
    /// file or a cache for another chain or local key returns zero. An invalid
    /// format returns `InvalidData` without adding candidates. Records outside
    /// the current endpoint policy or peer limit are ignored.
    pub fn load_persisted_peers(&mut self, path: &Path) -> io::Result<usize> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error),
        };
        let mut bytes = Vec::new();
        file.take(MAX_FILE_SIZE as u64 + 1)
            .read_to_end(&mut bytes)?;
        let (header, records) = bytes
            .split_first_chunk::<HEADER_SIZE>()
            .ok_or_else(invalid_format)?;
        let (records, trailing) = records.as_chunks::<RECORD_SIZE>();
        if bytes.len() > MAX_FILE_SIZE || !trailing.is_empty() || !header.starts_with(MAGIC) {
            return Err(invalid_format());
        }
        let (_, identity) = header.split_at(MAGIC.len());
        let (chain, owner) = identity.split_first_chunk::<4>().unwrap();
        if u32::from_be_bytes(*chain) != self.chain_id || owner != self.node.0.as_bytes() {
            return Ok(0);
        }

        let mut loaded = 0;
        for record in records {
            if self.records.len() >= self.max_peers {
                break;
            }
            let (peer, route) = decode_record(record);
            if !self.records.contains_key(&peer.node)
                && route.observed.port() != 0
                && self.valid_peer(peer)
                && self.register_candidate(peer.node, route, false)
            {
                loaded += 1;
            }
        }
        Ok(loaded)
    }

    /// Atomically replaces the cache with up to 4096 peers with live proofs.
    ///
    /// The file stores public identities and routes. On restart the caller
    /// supplies its static secret key separately. The parent directory must
    /// exist. Returns local write or sync errors to the caller.
    pub fn save_persisted_peers(&self, path: &Path) -> io::Result<()> {
        let parent = path
            .parent()
            .filter(|directory| !directory.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let (temporary, mut file) = create_temp_file(parent)?;
        let result = (|| {
            let mut writer = io::BufWriter::new(&mut file);
            writer.write_all(MAGIC)?;
            writer.write_all(&self.chain_id.to_be_bytes())?;
            writer.write_all(self.node.0.as_bytes())?;
            let now = Instant::now();
            let live = self.records.iter().filter_map(|(node, record)| {
                let bond = record.bond.as_ref().filter(|bond| bond.expires > now)?;
                Some((*node, bond.route))
            });
            for (node, route) in live.take(MAX_RECORDS) {
                write_record(&mut writer, node, route)?;
            }
            writer.flush()?;
            drop(writer);
            file.sync_all()?;
            fs::rename(&temporary, path)
        })();
        if let Err(error) = result {
            let _ = fs::remove_file(temporary);
            return Err(error);
        }
        File::open(parent)?.sync_all()
    }
}

fn decode_record(record: &[u8; RECORD_SIZE]) -> (DiscoveryPeer, Route) {
    let (node, address_and_ports) = record.split_first_chunk::<64>().unwrap();
    let (address, ports) = address_and_ports.split_first_chunk::<16>().unwrap();
    let [
        observed_high,
        observed_low,
        udp_high,
        udp_low,
        tcp_high,
        tcp_low,
    ] = <[u8; 6]>::try_from(ports).unwrap();
    let address = IpAddr::V6(Ipv6Addr::from(*address)).to_canonical();
    let advertised = DiscoveryEndpoint {
        address,
        udp_port: u16::from_be_bytes([udp_high, udp_low]),
        tcp_port: u16::from_be_bytes([tcp_high, tcp_low]),
    };
    (
        DiscoveryPeer {
            node: NodeId::new(*node),
            endpoint: advertised,
        },
        Route {
            observed: SocketAddr::new(address, u16::from_be_bytes([observed_high, observed_low])),
            advertised,
        },
    )
}

fn write_record(writer: &mut impl Write, node: NodeId, route: Route) -> io::Result<()> {
    let address = match route.advertised.address {
        IpAddr::V4(address) => address.to_ipv6_mapped(),
        IpAddr::V6(address) => address,
    };
    writer.write_all(node.0.as_bytes())?;
    writer.write_all(&address.octets())?;
    writer.write_all(&route.observed.port().to_be_bytes())?;
    writer.write_all(&route.advertised.udp_port.to_be_bytes())?;
    writer.write_all(&route.advertised.tcp_port.to_be_bytes())
}

fn create_temp_file(parent: &Path) -> io::Result<(PathBuf, File)> {
    loop {
        let index = NEXT_TEMP_FILE.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(
            ".rustaxa-peer-cache-{}-{index}",
            std::process::id()
        ));
        match File::create_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
}

fn invalid_format() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "invalid discovery peer cache")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::DiscoveryConfig;
    use std::{net::Ipv4Addr, thread, time::Duration};

    const CHAIN_ID: u32 = 841;

    fn config(seeds: Vec<DiscoveryPeer>) -> DiscoveryConfig {
        DiscoveryConfig {
            bind_addr: SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0),
            advertised_endpoint: DiscoveryEndpoint {
                address: Ipv4Addr::UNSPECIFIED.into(),
                udp_port: 0,
                tcp_port: 31000,
            },
            chain_id: CHAIN_ID,
            allow_local_discovery: true,
            max_peers: 16,
            boot_peers: seeds,
            trusted_peers: Vec::new(),
        }
    }

    fn peer(discovery: &Discovery) -> DiscoveryPeer {
        DiscoveryPeer {
            node: discovery.node_id(),
            endpoint: discovery.advertised_endpoint(),
        }
    }

    fn poll_until<const N: usize>(
        mut services: [&mut Discovery; N],
        predicate: impl Fn(&[&mut Discovery; N]) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !predicate(&services) {
            for discovery in &mut services {
                discovery.poll().unwrap();
            }
            assert!(Instant::now() < deadline, "discovery timed out");
            thread::sleep(Duration::from_millis(5));
        }
    }

    struct CachePath(PathBuf);

    impl CachePath {
        fn new() -> Self {
            let (path, _) = create_temp_file(&std::env::temp_dir()).unwrap();
            fs::remove_file(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for CachePath {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    #[test]
    fn restart_probes_persisted_peers_with_bootnode_offline() {
        let cache = CachePath::new();
        let mut boot = Discovery::bind_with_key(config(Vec::new()), [1; 32]).unwrap();
        let boot_peer = peer(&boot);
        let key = [2; 32];
        let mut first = Discovery::bind_with_key(config(vec![boot_peer]), key).unwrap();
        let mut second = Discovery::bind_with_key(config(vec![boot_peer]), [3; 32]).unwrap();
        let second_peer = peer(&second);

        poll_until([&mut boot, &mut first, &mut second], |nodes| {
            nodes[0].peers().count() == 2
                && nodes[1].peers().any(|peer| peer == boot_peer)
                && nodes[2].peers().any(|peer| peer == boot_peer)
        });
        first.lookup_at = Instant::now();
        poll_until([&mut boot, &mut first, &mut second], |nodes| {
            nodes[1].peers().any(|peer| peer == second_peer)
        });
        first.save_persisted_peers(&cache.0).unwrap();

        let mut restarted = config(vec![boot_peer]);
        restarted.bind_addr = first.local_addr();
        drop(first);
        drop(boot);
        let mut first = Discovery::bind_with_key(restarted, key).unwrap();
        assert_eq!(first.load_persisted_peers(&cache.0).unwrap(), 1);
        assert_eq!(first.load_persisted_peers(&cache.0).unwrap(), 0);
        assert_eq!(first.peers().count(), 0);
        assert!(!first.is_trusted(second_peer.node));
        poll_until([&mut first, &mut second], |nodes| {
            nodes[0].peers().any(|peer| peer == second_peer)
        });
        assert_eq!(first.peers().collect::<Vec<_>>(), [second_peer]);
    }

    #[test]
    fn cache_checks_identity_chain_capacity_and_shape() {
        let cache = CachePath::new();
        let key = [1; 32];
        let mut source = Discovery::bind_with_key(config(Vec::new()), key).unwrap();
        let mut other = Discovery::bind_with_key(config(vec![peer(&source)]), [2; 32]).unwrap();
        let other_peer = peer(&other);
        assert_eq!(source.load_persisted_peers(&cache.0).unwrap(), 0);
        poll_until([&mut source, &mut other], |nodes| {
            nodes[0].peers().any(|peer| peer == other_peer)
        });
        source.save_persisted_peers(&cache.0).unwrap();

        let mut wrong_key = Discovery::bind_with_key(config(Vec::new()), [3; 32]).unwrap();
        assert_eq!(wrong_key.load_persisted_peers(&cache.0).unwrap(), 0);
        let mut different_chain = config(Vec::new());
        different_chain.chain_id += 1;
        let mut wrong_chain = Discovery::bind_with_key(different_chain, key).unwrap();
        assert_eq!(wrong_chain.load_persisted_peers(&cache.0).unwrap(), 0);

        let mut full_config = config(vec![peer(&wrong_key)]);
        full_config.max_peers = 1;
        let mut full = Discovery::bind_with_key(full_config, key).unwrap();
        assert_eq!(full.load_persisted_peers(&cache.0).unwrap(), 0);

        let mut bytes = fs::read(&cache.0).unwrap();
        bytes.push(0);
        fs::write(&cache.0, &bytes).unwrap();
        let mut restarted = Discovery::bind_with_key(config(Vec::new()), key).unwrap();
        let error = restarted.load_persisted_peers(&cache.0).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert!(restarted.records.is_empty());
        source.save_persisted_peers(&cache.0).unwrap();
        assert_eq!(restarted.load_persisted_peers(&cache.0).unwrap(), 1);
    }
}
