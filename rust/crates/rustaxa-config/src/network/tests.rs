use super::*;
use crate::arguments::StartArgs;
use crate::node_settings::NodeSettings;
use std::{fs, path::Path};

const FIXTURE: &str =
    include_str!("../../../../../tests/py/fixtures/node_configuration/qualified_devnet.toml");

fn resolve(input: &str, cli: &[&str], threads: u32) -> Result<NetworkSettings> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("config.toml");
    fs::write(&path, input)?;
    let mut args = vec![
        format!("--config={}", path.display()),
        "--genesis=g".into(),
        "--wallet=w".into(),
    ];
    args.extend(cli.iter().map(|arg| arg.to_string()));
    let (settings, _) = NodeSettings::load(&StartArgs::parse(&args)?, Path::new("."), threads)?;
    assert_eq!(fs::read_to_string(path)?, input);
    Ok(settings.network)
}

#[test]
fn runtime_ports_and_public_ip_preserve_the_operator_file() {
    let network = resolve(FIXTURE, &["--port=0", "--public-ip="], 0).unwrap();
    assert_eq!(network.listen_port, 10002);
    assert!(network.public_ip.is_empty());
    assert_eq!(network.packets_processing_threads, 3);
    assert_eq!(network.worker_threads, 1);
    let network = resolve(FIXTURE, &["--port", "4123", "--public-ip=::1"], 8).unwrap();
    assert_eq!(network.listen_port, 4123);
    assert_eq!(network.public_ip, "::1");
    assert_eq!(network.packets_processing_threads, 8);
    assert_eq!(network.worker_threads, 4);
    for flags in [
        &["--port"][..],
        &["--port=65536"],
        &["--port=0", "--port=1"],
        &["--public-ip=host.invalid"],
        &["--port", "1", "2"],
    ] {
        assert!(resolve(FIXTURE, flags, 8).is_err(), "{flags:?}");
    }
}

#[test]
fn boot_replace_and_append_select_peers_by_id_and_preserve_order() {
    let first = "ab".repeat(64);
    let second = "cd".repeat(64);
    let third = "ef".repeat(64);
    let input = FIXTURE.replace("boot_nodes = []", &format!(
        r#"boot_nodes = [{{ id = "{first}", ip = "old.local", port = 11 }}, {{ id = "{second}", ip = "other.local", port = 12 }}]"#
    )).replace("priority_nodes = []", &format!(r#"priority_nodes = ["0x{second}"]"#));
    let update = format!("new.local:22/{}", first.to_uppercase());
    let addition = format!("[::1]:33/{third}");
    let network = resolve(&input, &["--boot-nodes-append", &update, &addition], 32).unwrap();
    let peers: Vec<_> = network
        .boot_nodes
        .iter()
        .map(|peer| (peer.id.as_str(), peer.ip.as_str(), peer.port))
        .collect();
    assert_eq!(
        peers,
        [
            (first.as_str(), "new.local", 22),
            (second.as_str(), "other.local", 12),
            (third.as_str(), "::1", 33)
        ]
    );
    assert_eq!(network.priority_nodes, [second]);
    let replaced = resolve(&input, &["--boot-nodes", &addition], 32).unwrap();
    assert_eq!(replaced.boot_nodes.len(), 1);
    assert_eq!(replaced.boot_nodes[0].id, third);
    assert!(
        resolve(
            &input,
            &["--boot-nodes", &addition, "--boot-nodes-append", &update],
            32
        )
        .is_err()
    );
}

#[test]
fn malformed_peer_entries_are_rejected_before_startup() {
    let id = "01".repeat(64);
    for value in [
        format!("a:0/{id}"),
        format!("a:65536/{id}"),
        format!(":1/{id}"),
        format!("bad host:5/{id}"),
        format!("[example.com]:5/{id}"),
        "host:5/zz".into(),
        "host:5".into(),
    ] {
        assert!(
            resolve(FIXTURE, &["--boot-nodes", &value], 32).is_err(),
            "{value}"
        );
    }
    let invalid_priority = FIXTURE.replace("priority_nodes = []", "priority_nodes = ['abc']");
    assert!(resolve(&invalid_priority, &[], 32).is_err());
    let invalid_boot = FIXTURE.replace(
        "boot_nodes = []",
        &format!(r#"boot_nodes = [{{ id = "{id}", ip = "", port = 1 }}]"#),
    );
    assert!(resolve(&invalid_boot, &[], 32).is_err());
}

#[test]
fn packet_limits_use_effective_worker_count_and_ddos_controls() {
    let zero_peers = FIXTURE.replace("ideal_peer_count = 15", "ideal_peer_count = 0");
    assert!(resolve(&zero_peers, &[], 16).is_err());
    let with_many_threads = FIXTURE.replace(
        "packets_processing_threads = 14",
        "packets_processing_threads = 31",
    );
    assert!(resolve(&with_many_threads, &[], 64).is_err());
    assert_eq!(
        resolve(&with_many_threads, &[], 16)
            .unwrap()
            .packets_processing_threads,
        16
    );
    for invalid in [
        FIXTURE.replace(
            "peer_max_packets_processing_time_us = 10000000",
            "peer_max_packets_processing_time_us = 0",
        ),
        FIXTURE.replace(
            "packets_stats_time_period_ms = 60000",
            "packets_stats_time_period_ms = 0",
        ),
    ] {
        assert!(resolve(&invalid, &[], 16).is_err());
    }
}

#[test]
fn explicit_writes_preserve_peer_comments_and_skip_transient_settings() {
    let id = "ab".repeat(64);
    let other = "cd".repeat(64);
    let input = FIXTURE.replace("boot_nodes = []", "").replace(
        "[network.rpc]",
        &format!("[[network.boot_nodes]] # row\nid = '0x{}' # identity\nip = 'old.local' # DNS\nport = 0x10 # port\n\n[network.rpc]", id.to_uppercase()),
    );
    let mut document: toml_edit::DocumentMut = input.parse().unwrap();
    let mut overrides = NetworkOverrides::default();
    overrides.parse_option("--port", &["4321"]).unwrap();
    overrides
        .parse_option("--public-ip", &["127.0.0.2"])
        .unwrap();
    let mut network = resolve(&input, &[], 8).unwrap();
    overrides.apply(&mut network).unwrap();
    overrides.persist(&mut document, &network).unwrap();
    assert_eq!(document.to_string(), input);

    overrides
        .parse_option(
            "--boot-nodes-append",
            &[
                &format!("new.local:16/{id}"),
                &format!("other.local:42/{other}"),
            ],
        )
        .unwrap();
    overrides.apply(&mut network).unwrap();
    overrides.persist(&mut document, &network).unwrap();
    let saved = document.to_string();
    assert!(saved.contains("[[network.boot_nodes]] # row"));
    assert!(saved.contains(&format!("id = '0x{}' # identity", id.to_uppercase())));
    assert!(saved.contains("ip = \"new.local\" # DNS"));
    assert!(saved.contains("port = 0x10 # port"));
    let parsed = resolve(&saved, &[], 8).unwrap();
    assert_eq!(parsed.listen_port, 10002);
    assert!(parsed.public_ip.is_empty());
    assert_eq!(parsed.boot_nodes[1].id, other);

    let mut replace = NetworkOverrides::default();
    replace
        .parse_option("--boot-nodes", &[&format!("other.local:42/{other}")])
        .unwrap();
    replace.apply(&mut network).unwrap();
    replace.persist(&mut document, &network).unwrap();
    let parsed = resolve(&document.to_string(), &[], 8).unwrap();
    assert_eq!(parsed.boot_nodes.len(), 1);
    assert_eq!(parsed.boot_nodes[0].id, other);
}
