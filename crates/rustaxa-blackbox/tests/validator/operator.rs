use super::support::*;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

#[path = "services.rs"]
mod service_checks;
pub use service_checks::{logging, services};

#[path = "wallets.rs"]
mod wallets_checks;
pub use wallets_checks::wallets;

#[path = "files.rs"]
mod files_checks;
pub use files_checks::files;

#[path = "commands.rs"]
mod commands_checks;
pub use commands_checks::cli;

const INPUTS: [&str; 3] = ["config.toml", "genesis.json", "wallet.json"];
const RECIPIENT: &str = "0x1111111111111111111111111111111111111111";
const PORTS: [u16; 6] = [10002, 7777, 8777, 9777, 6777, 8888];
const GENESIS: &str = "qualified_devnet_genesis.json";

struct Observation {
    state: Value,
    wallets: Vec<[String; 3]>,
}

fn inputs(node: &Path, wallets: &[&str]) -> Result<Vec<Vec<u8>>> {
    ["config.toml", "genesis.json"]
        .into_iter()
        .chain(wallets.iter().copied())
        .map(|name| fs::read(node.join(name)).map_err(Into::into))
        .collect()
}

fn launch(
    run: &Run,
    node: &Path,
    label: &str,
    data: &str,
    wallets: &[&str],
    extra: &[&str],
) -> Result<Process> {
    let mut args = vec![
        "--config",
        "config.toml",
        "--genesis",
        "genesis.json",
        "--data-dir",
        data,
        "--wallet",
    ];
    args.extend(wallets);
    args.extend(extra);
    Process::start(
        run.command(node, &args),
        node.join(format!("{label}.stdout")),
    )
}

fn state(genesis: bool) -> Result<Value> {
    let (height, balance, count) = if genesis {
        ("0x0", "0xa", 0)
    } else {
        ("0x4", "0x10", 3)
    };
    ensure!(rpc(7777, "eth_chainId", json!([]))? == "0x34b");
    ensure!(rpc(7777, "eth_blockNumber", json!([]))? == height);
    let coinbase = rpc(7777, "eth_coinbase", json!([]))?;
    let mut result = None;
    for tag in ["latest", height] {
        let block = rpc(7777, "eth_getBlockByNumber", json!([tag, false]))?;
        ensure!(block["number"] == height);
        ensure!(rpc(7777, "eth_getBalance", json!([RECIPIENT, tag]))? == balance);
        let transactions = block["transactions"]
            .as_array()
            .context("missing transactions")?;
        ensure!(transactions.len() == count);
        for value in [&block["hash"], &block["stateRoot"]]
            .into_iter()
            .chain(transactions)
        {
            let value = value
                .as_str()
                .context("missing block hash, state root or transaction hash")?;
            ensure!(
                value.starts_with("0x") && value.len() == 66 && hex::decode(&value[2..]).is_ok()
            );
        }
        if genesis {
            ensure!(
                block["hash"]
                    == "0x3148d326cd411389616088eafdfff6189eb31d7e8c2940592dcbdcbe4330d7ac"
            );
        }
        let observed = json!({"height":height,"coinbase":coinbase,"balance":balance,
            "hash":block["hash"],"stateRoot":block["stateRoot"],"transactions":transactions});
        if let Some(previous) = result.as_ref() {
            ensure!(
                previous == &observed,
                "latest and explicit selectors differ"
            );
        }
        result = Some(observed);
    }
    result.context("no finalized result")
}

fn stores(run: &Run, node: &Path, pid: u32, data: &str) -> Result<()> {
    let expected = [
        node.join(data).join("db/db"),
        node.join(data).join("db/state_db"),
    ];
    let seed = std::env::var_os("RUSTAXA_BLACKBOX_SEED")
        .map(|_| run.seed())
        .transpose()?;
    let mut opened = [false; 2];
    for fd in fs::read_dir(format!("/proc/{pid}/fd"))? {
        let Ok(target) = fs::read_link(fd?.path()) else {
            continue;
        };
        ensure!(
            !seed.as_ref().is_some_and(|seed| target.starts_with(seed)),
            "validator opened the original seed"
        );
        ensure!(
            !target.starts_with(&run.work) || target.starts_with(node),
            "validator opened files outside its operator copy"
        );
        for (index, path) in expected.iter().enumerate() {
            opened[index] |= target.starts_with(path);
        }
    }
    ensure!(opened == [true, true], "validator must open both stores");
    Ok(())
}

fn fresh_operator_node(run: &Run, name: &str) -> Result<std::path::PathBuf> {
    let node = run.work.join(name);
    fs::create_dir(&node)?;
    fs::copy(
        operator_fixture("qualified_devnet.toml"),
        node.join("config.toml"),
    )?;
    fs::copy(operator_fixture(GENESIS), node.join("genesis.json"))?;
    Ok(node)
}

fn log_records(node: &Path, prefix: &str, target: &str, event: &str) -> Result<Vec<Value>> {
    let mut records = Vec::new();
    let directory = node.join("data/logs");
    if !directory.exists() {
        return Ok(records);
    }
    for file in fs::read_dir(directory)? {
        let file = file?;
        if !file.file_name().to_string_lossy().starts_with(prefix) {
            continue;
        }
        let bytes = fs::read(file.path())?;
        for line in bytes.split_inclusive(|byte| *byte == b'\n') {
            if !line.ends_with(b"\n") {
                continue;
            }
            let record: Value = serde_json::from_slice(line)
                .with_context(|| format!("invalid JSON log in {}", file.path().display()))?;
            if record["target"] == target && record["fields"]["event"] == event {
                records.push(record);
            }
        }
    }
    Ok(records)
}

fn reported_wallets(log: &str) -> Result<Vec<[String; 3]>> {
    let mut records: Vec<Value> = log
        .lines()
        .filter(|line| line.starts_with('{'))
        .map(serde_json::from_str::<Value>)
        .collect::<serde_json::Result<Vec<_>>>()?
        .into_iter()
        .filter(|record| {
            record["target"] == "rustaxa::validator"
                && record["fields"]["event"] == "wallet_selected"
        })
        .collect();
    records.sort_by_key(|record| record["fields"]["wallet_index"].as_u64());
    ensure!(!records.is_empty(), "missing wallet selection records");
    records
        .into_iter()
        .enumerate()
        .map(|(index, record)| {
            let fields = &record["fields"];
            ensure!(fields["wallet_index"] == index);
            Ok([
                fields["node_public_key"]
                    .as_str()
                    .context("missing node public key")?
                    .into(),
                fields["address"]
                    .as_str()
                    .context("missing address")?
                    .into(),
                fields["vrf_public_key"]
                    .as_str()
                    .context("missing VRF public key")?
                    .into(),
            ])
        })
        .collect()
}

fn observe(
    run: &Run,
    node: &Path,
    label: &str,
    data: &str,
    wallets: &[&str],
    extra: &[&str],
    genesis: bool,
) -> Result<Observation> {
    let mut logging = vec!["--log-channels-append", "rustaxa::validator:DEBUG"];
    logging.extend_from_slice(extra);
    let mut process = launch(run, node, label, data, wallets, &logging)?;
    process.ready(7777)?;
    let state = state(genesis)?;
    stores(run, node, process.pid(), data)?;
    for port in PORTS {
        connect(port)?;
    }
    if extra.contains(&"--node-secret") || extra.iter().any(|arg| arg.starts_with("--node-secret="))
    {
        let cmdline = fs::read(format!("/proc/{}/cmdline", process.pid()))?;
        for secret in key_arguments(extra) {
            ensure!(
                !cmdline
                    .windows(secret.len())
                    .any(|part| part == secret.as_bytes()),
                "secret remained in process arguments"
            );
        }
    }
    process.stop(true)?;
    let mut log = process.output()?;
    for secret in key_arguments(extra) {
        log = log.replace(secret, "[REDACTED]");
    }
    fs::write(&process.log, &log)?;
    let wallets = reported_wallets(&log)?;
    ensure!(state["coinbase"] == format!("0x{}", wallets.first().context("missing wallet")?[1]));
    write_json(&node.join(format!("{label}.json")), &state)?;
    Ok(Observation { state, wallets })
}

fn key_arguments<'a>(args: &[&'a str]) -> Vec<&'a str> {
    args.iter()
        .enumerate()
        .filter_map(|(index, arg)| {
            for flag in ["--node-secret", "--vrf-secret"] {
                if *arg == flag {
                    return args.get(index + 1).copied();
                }
                if let Some(value) = arg.strip_prefix(flag).and_then(|arg| arg.strip_prefix('=')) {
                    return Some(value);
                }
            }
            None
        })
        .filter(|key| !key.is_empty())
        .collect()
}

fn standard(run: &Run, node: &Path, label: &str) -> Result<Observation> {
    observe(run, node, label, "data", &["wallet.json"], &[], false)
}

#[derive(Debug)]
enum Refusal {
    Message(&'static str),
    CorruptStoreOnRestore,
}

impl From<&'static str> for Refusal {
    fn from(message: &'static str) -> Self {
        Self::Message(message)
    }
}

impl Refusal {
    fn matches(&self, output: &str) -> bool {
        match self {
            Self::Message(message) => output.to_lowercase().contains(&message.to_lowercase()),
            Self::CorruptStoreOnRestore => output
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .any(|record| {
                    record["target"] == "rustaxa::storage"
                        && record["level"] == "ERROR"
                        && record["fields"]["event"] == "storage_operation_failed"
                        && record["fields"]["operation"] == "restore"
                        && record["fields"]["error_class"] == "corrupt"
                }),
        }
    }
}

fn refused(
    run: &Run,
    node: &Path,
    label: &str,
    data: &str,
    wallets: &[&str],
    extra: &[&str],
    expected: impl Into<Refusal>,
) -> Result<()> {
    let expected = expected.into();
    let before = inputs(node, wallets)?;
    let mut process = launch(run, node, label, data, wallets, extra)?;
    let status = process.wait(Duration::from_secs(30))?;
    ensure!(
        status.code().is_some_and(|code| code != 0) && expected.matches(&process.output()?),
        "{label}: expected {expected:?}, got {status}; see {}",
        process.log.display()
    );
    ensure!(
        inputs(node, wallets)? == before,
        "{label} changed operator inputs"
    );
    println!("{label}: refused startup and preserved operator inputs");
    Ok(())
}

pub fn examples(run: &Run) -> Result<()> {
    let profiles = Path::new(FIXTURES).join("validator_cluster");
    let cases = std::iter::once((
        "operator".to_owned(),
        Path::new(REPO).join("docs/example_config.toml"),
        "843",
    ))
    .chain((1..=5).map(|i| {
        (
            format!("profile-{i}"),
            profiles.join(format!("config{i}.toml")),
            "0",
        )
    }));
    for (name, source, chain) in cases {
        let dir = run.work.join(&name);
        fs::create_dir(&dir)?;
        let config = fs::read(source)?;
        fs::write(dir.join("config.toml"), &config)?;
        run.invoke(
            &dir,
            "generate",
            &[
                "--command",
                "config",
                "--chain-id",
                chain,
                "--config",
                "config.toml",
                "--wallet",
                "wallet.json",
                "--genesis",
                "genesis.json",
            ],
            None,
        )?;
        ensure!(fs::read(dir.join("config.toml"))? == config && dir.join("wallet.json").is_file());
        ensure!(read_json(&dir.join("genesis.json"))?["chain_id"] == chain.parse::<u64>()?);
        ensure!(!dir.join("data/db").exists());
    }
    if std::env::var_os("RUSTAXA_BLACKBOX_SEED").is_some() {
        let node = run.seeded_node("operator-restart")?;
        fs::copy(
            Path::new(REPO).join("docs/example_config.toml"),
            node.join("config.toml"),
        )?;
        let before = inputs(&node, &["wallet.json"])?;
        let mut expected = None;
        for label in ["start", "restart"] {
            let mut process = Process::start(
                run.command(
                    &node,
                    &[
                        "--config",
                        "config.toml",
                        "--wallet",
                        "wallet.json",
                        "--genesis",
                        "genesis.json",
                    ],
                ),
                node.join(format!("{label}.stdout")),
            )?;
            process.ready(7777)?;
            let observed = state(false)?;
            stores(run, &node, process.pid(), "data")?;
            process.stop(true)?;
            ensure!(inputs(&node, &["wallet.json"])? == before);
            if let Some(previous) = &expected {
                ensure!(previous == &observed);
            }
            expected = Some(observed);
        }
    }
    Ok(())
}

pub fn restart(run: &Run) -> Result<()> {
    let node = run.seeded_node("operator")?;
    let before = inputs(&node, &["wallet.json"])?;
    let first = standard(run, &node, "start")?;
    let second = standard(run, &node, "restart")?;
    ensure!(inputs(&node, &["wallet.json"])? == before);
    ensure!(first.state == second.state && first.wallets == second.wallets);

    let fresh = run.seeded_node("fresh")?;
    fs::copy(operator_fixture(GENESIS), fresh.join("genesis.json"))?;
    let before = inputs(&fresh, &["wallet.json"])?;
    let first = observe(
        run,
        &fresh,
        "first-start",
        "new-data",
        &["wallet.json"],
        &[],
        true,
    )?;
    let second = observe(
        run,
        &fresh,
        "fresh-restart",
        "new-data",
        &["wallet.json"],
        &[],
        true,
    )?;
    ensure!(first.state == second.state && inputs(&fresh, &["wallet.json"])? == before);
    let primary = fresh.join("new-data/db/db");
    let detached = fresh.join("detached-primary");
    fs::rename(&primary, &detached)?;
    refused(
        run,
        &fresh,
        "missing-primary",
        "new-data",
        &["wallet.json"],
        &[],
        "PRODUCTION_PRIMARY_PATH_MISSING",
    )?;
    ensure!(!primary.exists());
    fs::rename(&detached, &primary)?;
    let concrete = fresh.join("new-data/db/state_db");
    let original = fresh.join("original-state");
    fs::rename(&concrete, &original)?;
    observe(
        run,
        &fresh,
        "second-pair",
        "other-data",
        &["wallet.json"],
        &[],
        true,
    )?;
    let foreign = fresh.join("other-data/db/state_db");
    fs::rename(&foreign, &concrete)?;
    refused(
        run,
        &fresh,
        "mismatched-pair",
        "new-data",
        &["wallet.json"],
        &[],
        "PRODUCTION_CONCRETE_PAIRING_MISMATCH",
    )?;
    fs::rename(&concrete, &foreign)?;
    fs::rename(&original, &concrete)?;
    ensure!(
        observe(
            run,
            &fresh,
            "restored-pair",
            "new-data",
            &["wallet.json"],
            &[],
            true
        )?
        .state
            == first.state
    );

    let missing = run.seeded_node("missing-store")?;
    fs::rename(
        missing.join("data/db/state_db"),
        missing.join("detached-state"),
    )?;
    refused(
        run,
        &missing,
        "missing-concrete",
        "data",
        &["wallet.json"],
        &[],
        "PRODUCTION_CONCRETE_PATH_MISSING",
    )?;
    for (label, expected) in [
        ("foreign-genesis", Refusal::CorruptStoreOnRestore),
        (
            "invalid-signature",
            Refusal::Message("PRODUCTION_SELECTED_GENESIS_SIGNATURE_INVALID"),
        ),
    ] {
        let node = run.seeded_node(label)?;
        let file = node.join("genesis.json");
        let mut genesis = read_json(&file)?;
        if label == "foreign-genesis" {
            let balances = genesis["initial_balances"]
                .as_object_mut()
                .context("missing balances")?;
            let (_, value) = balances
                .iter_mut()
                .find(|(key, _)| key.trim_start_matches("0x") == &RECIPIENT[2..])
                .context("missing fixture recipient")?;
            *value = json!("0x11");
        } else {
            genesis["dag_genesis_block"]["sig"] = json!("00".repeat(65));
        }
        write_json(&file, &genesis)?;
        refused(run, &node, label, "data", &["wallet.json"], &[], expected)?;
    }
    Ok(())
}
