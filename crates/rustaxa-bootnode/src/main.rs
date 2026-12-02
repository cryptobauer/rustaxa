//! Standalone Taraxa UDP discovery service.
//!
//! The executable loads one persistent identity, selects the chain's seed
//! peers, and polls a bounded discovery table on one UDP socket.

mod identity;
mod options;
mod seeds;

use std::{
    io::{self, Write},
    net::{IpAddr, SocketAddr},
    process::ExitCode,
    thread,
    time::Duration,
};

use anyhow::{Context, Result};
use rustaxa_network::discovery::{Discovery, DiscoveryConfig, DiscoveryEndpoint};
use serde_json::json;

use options::Options;

const MAX_DISCOVERY_PEERS: usize = 4096;
const POLL_INTERVAL: Duration = Duration::from_millis(10);

fn main() -> ExitCode {
    let options = Options::parse();
    let result = if options.version {
        print_version()
    } else {
        run(options)
    };
    if let Err(error) = result {
        eprintln!("taraxa-bootnode: {error:#}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Prints the same version fields as the C++ bootnode. CMake supplies the
/// release and Git metadata. Direct Cargo builds use the package version.
fn print_version() -> Result<()> {
    let version = json!({
        "version": option_env!("TARAXA_BOOTNODE_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")),
        "git_branch": option_env!("TARAXA_BOOTNODE_GIT_BRANCH").unwrap_or_default(),
        "git_commit_hash": option_env!("TARAXA_BOOTNODE_GIT_COMMIT_HASH").unwrap_or_default(),
        "git_commit_date": option_env!("TARAXA_BOOTNODE_GIT_COMMIT_DATE").unwrap_or_default(),
        "git_description": option_env!("TARAXA_BOOTNODE_GIT_DESCRIPTION").unwrap_or_default(),
    });
    let mut output = io::stdout().lock();
    serde_json::to_writer_pretty(&mut output, &version)?;
    writeln!(output)?;
    output.flush().context("write version")
}

/// Starts the UDP service and prints its enode URI after a successful bind.
/// Socket and identity errors terminate the process with a failure status.
fn run(options: Options) -> Result<()> {
    let secret = identity::load(options.wallet.as_deref())?;
    let bind_addr = SocketAddr::new(options.listen_ip, options.listen_port);
    let auto_address = match options.listen_ip {
        IpAddr::V4(_) => std::net::Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => std::net::Ipv6Addr::UNSPECIFIED.into(),
    };
    let config = DiscoveryConfig {
        bind_addr,
        advertised_endpoint: DiscoveryEndpoint {
            address: options.public_ip.unwrap_or(auto_address),
            udp_port: options.public_ip.map_or(0, |_| options.listen_port),
            tcp_port: options.listen_port,
        },
        chain_id: options.chain_id,
        allow_local_discovery: !options.deny_local_discovery,
        max_peers: MAX_DISCOVERY_PEERS,
        boot_peers: Vec::new(),
        trusted_peers: Vec::new(),
    };
    let discovery = Discovery::bind(config, secret)
        .with_context(|| format!("start discovery on {bind_addr}"))?;
    let seeds = seeds::for_chain(options.chain_id, discovery.node_id())?;
    let mut discovery = discovery
        .with_seed_resolution(seeds, options.log_verbosity > 0)
        .with_context(|| format!("start discovery on {bind_addr}"))?;

    let endpoint = discovery.advertised_endpoint().udp_addr();
    let advertised = if endpoint.ip().is_unspecified() {
        SocketAddr::new(
            match endpoint.ip() {
                IpAddr::V4(_) => std::net::Ipv4Addr::LOCALHOST.into(),
                IpAddr::V6(_) => std::net::Ipv6Addr::LOCALHOST.into(),
            },
            endpoint.port(),
        )
    } else {
        endpoint
    };
    {
        let mut output = io::stdout().lock();
        if options.log_verbosity > 0 {
            writeln!(output, "taraxa-bootnode, a Taraxa bootnode implementation")?;
        }
        writeln!(
            output,
            "Node ID: enode://{}@{advertised}",
            hex::encode(discovery.node_id().0.as_bytes())
        )?;
        output.flush().context("write node identity")?;
    }

    loop {
        discovery.poll().context("poll discovery")?;
        thread::sleep(POLL_INTERVAL);
    }
}
