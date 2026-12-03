//! Command-line options for the standalone discovery service.

use std::{net::IpAddr, path::PathBuf};

use clap::{Arg, ArgAction, Command, value_parser};

#[derive(Clone, Copy)]
pub(super) enum LogFormat {
    Compact,
    Json,
}

pub(super) struct Options {
    pub(super) version: bool,
    pub(super) public_ip: Option<IpAddr>,
    pub(super) listen_ip: IpAddr,
    pub(super) listen_port: u16,
    pub(super) chain_id: u32,
    pub(super) deny_local_discovery: bool,
    pub(super) log_verbosity: u8,
    pub(super) log_format: LogFormat,
    pub(super) wallet: Option<PathBuf>,
}

impl Options {
    /// Parses the bootnode CLI or prints help or a usage error and exits.
    pub(super) fn parse() -> Self {
        let args = Command::new("rustaxa-bootnode")
            .about("Run Rustaxa UDP peer discovery")
            .arg(
                Arg::new("version")
                    .long("version")
                    .help("Print version information as JSON")
                    .action(ArgAction::SetTrue),
            )
            .arg(
                Arg::new("public-ip")
                    .long("public-ip")
                    .value_name("IP")
                    .value_parser(value_parser!(IpAddr))
                    .help("Set the advertised IP address. By default, use automatic discovery"),
            )
            .arg(
                Arg::new("listen-ip")
                    .long("listen-ip")
                    .value_name("IP")
                    .value_parser(value_parser!(IpAddr))
                    .default_value("0.0.0.0")
                    .help("Set the local IP address"),
            )
            .arg(
                Arg::new("listen")
                    .long("listen")
                    .value_name("PORT")
                    .value_parser(value_parser!(u16).range(1..))
                    .default_value("10002")
                    .help("Set the local UDP port"),
            )
            .arg(
                Arg::new("chain-id")
                    .long("chain-id")
                    .value_name("ID")
                    .value_parser(value_parser!(u32))
                    .default_value("841")
                    .help("Select the chain and its bootstrap peers"),
            )
            .arg(
                Arg::new("deny-local-discovery")
                    .long("deny-local-discovery")
                    .action(ArgAction::SetTrue)
                    .help("Reject local addresses in discovery"),
            )
            .arg(
                Arg::new("number-of-threads")
                    .long("number-of-threads")
                    .value_name("COUNT")
                    .value_parser(value_parser!(u32).range(1..))
                    .default_value("1")
                    .help("Compatibility option. The UDP socket uses one worker"),
            )
            .arg(
                Arg::new("log-verbosity")
                    .short('v')
                    .long("log-verbosity")
                    .value_name("LEVEL")
                    .value_parser(value_parser!(u8).range(0..=4))
                    .default_value("2")
                    .help("Set log verbosity from 0 (error) to 4 (trace)"),
            )
            .arg(
                Arg::new("log-format")
                    .long("log-format")
                    .default_value("compact")
                    .value_parser(["compact", "json"])
                    .help("Select the stderr log format"),
            )
            .arg(
                Arg::new("wallet")
                    .long("wallet")
                    .value_name("PATH")
                    .value_parser(value_parser!(PathBuf))
                    .help("Use the node_secret in a JSON wallet. Default: ~/.rustaxa/rustaxa-bootnode.key"),
            )
            .get_matches();
        Self {
            version: args.get_flag("version"),
            public_ip: args.get_one("public-ip").copied(),
            listen_ip: *args.get_one("listen-ip").unwrap(),
            listen_port: *args.get_one("listen").unwrap(),
            chain_id: *args.get_one("chain-id").unwrap(),
            deny_local_discovery: args.get_flag("deny-local-discovery"),
            log_verbosity: *args.get_one("log-verbosity").unwrap(),
            log_format: match args.get_one::<String>("log-format").unwrap().as_str() {
                "json" => LogFormat::Json,
                _ => LogFormat::Compact,
            },
            wallet: args.get_one("wallet").cloned(),
        }
    }
}
