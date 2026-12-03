use super::*;
use crate::websocket::WebSocket;

const BOOT: &str = "127.0.0.1:10022/7b1fcf0ec1078320117b96e9e9ad9032c06d030cf4024a598347a4623a14a421d4f030cf25ef368ab394a45e920e14b57a259a09c41767dd50d1da27b627412a";

pub fn services(run: &Run) -> Result<()> {
    for (name, args) in [
        ("light-flag", &["--light"][..]),
        ("light-plugin", &["--plugins", "light"]),
        (
            "light-tuning",
            &[
                "--light",
                "--light.history",
                "12345678",
                "--light.no_state_db_pruning",
                "--light.no_live_cleanup",
            ],
        ),
        ("light-config", &[]),
    ] {
        let node = run.seeded_node(name)?;
        if name == "light-config" {
            let config = node.join("config.toml");
            fs::write(
                &config,
                format!("is_light_node = true\n{}", fs::read_to_string(&config)?),
            )?;
        }
        let before = snapshot(&node.join("data/db"))?;
        refused(
            run,
            &node,
            name,
            "data",
            &["wallet.json"],
            args,
            "Local Light mode is not supported",
        )?;
        ensure!(snapshot(&node.join("data/db"))? == before);
    }
    for (name, enabled) in [
        ("default", &PORTS[..]),
        ("metrics-only", &[10002, 8888]),
        ("optional", &[10002, 7777]),
    ] {
        let node = run.seeded_node(name)?;
        let config = node.join("config.toml");
        let mut content = fs::read_to_string(&config)?.parse::<toml_edit::DocumentMut>()?;
        let network = content["network"]
            .as_table_mut()
            .context("missing network fixture")?;
        if name != "default" {
            network
                .remove("graphql")
                .context("missing GraphQL fixture")?;
            if name == "metrics-only" {
                network.remove("rpc").context("missing RPC fixture")?;
            } else {
                network
                    .remove("prometheus")
                    .context("missing Prometheus fixture")?;
                network["rpc"]
                    .as_table_mut()
                    .context("missing RPC fixture")?
                    .remove("ws_port");
            }
            fs::write(&config, content.to_string())?;
        }
        let mut process = launch(run, &node, name, "data", &["wallet.json"], &[])?;
        endpoints(enabled)?;
        process.stop(true)?;
    }
    let node = run.seeded_node("rpc-options")?;
    let mut process = launch(
        run,
        &node,
        "rpc-options",
        "data",
        &["wallet.json"],
        &["--rpc.enable-test-rpc", "--rpc.debug", "--rpc.threads", "3"],
    )?;
    process.ready(7777)?;
    ensure!(rpc(7777, "get_peer_count", json!([]))? == json!({"value":0}));
    ensure!(!rpc(7777, "debug_getPreviousBlockCertVotes", json!(["0x4"]))?.is_null());
    process.stop(true)?;

    let node = run.seeded_node("network")?;
    let config = node.join("config.toml");
    let initial = fs::read(&config)?;
    let mut process = launch(
        run,
        &node,
        "network",
        "data",
        &["wallet.json"],
        &[
            "--port",
            "10012",
            "--boot-nodes",
            BOOT,
            "--log-channels-append",
            "rustaxa::network:DEBUG",
        ],
    )?;
    endpoints(&[10012, 7777, 8777, 9777, 6777, 8888])?;
    process.stop(true)?;
    ensure!(
        log_records(
            &node,
            "Rustaxa_N1_",
            "rustaxa::network",
            "discovery_seed_configured"
        )?
        .iter()
        .any(|record| record["fields"]["seed"] == "127.0.0.1"
            && record["fields"]["seed_port"] == 10022)
    );
    ensure!(fs::read(config)? == initial);
    let mut process = launch(run, &node, "network-restart", "data", &["wallet.json"], &[])?;
    endpoints(&PORTS)?;
    ensure!(connect(10012).is_err());
    process.stop(true)?;

    Ok(())
}

pub fn logging(run: &Run) -> Result<()> {
    let node = fresh_operator_node(run, "logging")?;
    run.invoke(
        &node,
        "generate-wallet",
        &[
            "--command",
            "config",
            "--config",
            "config.toml",
            "--genesis",
            "genesis.json",
            "--wallet",
            "wallet.json",
        ],
        None,
    )?;
    let config = node.join("config.toml");
    let before = fs::read_to_string(&config)?;
    let mut process = launch(run, &node, "logging", "data", &["wallet.json"], &[])?;
    process.ready(7777)?;
    poll(Duration::from_secs(10), || {
        Ok((!log_records(
            &node,
            "Rustaxa_N1_",
            "rustaxa::validator",
            "validator_ready",
        )?
        .is_empty())
        .then_some(()))
    })?;
    send_marker()?;

    let mut changed = before.parse::<toml_edit::DocumentMut>()?;
    let profile = &mut changed["logging"]["configurations"][0];
    let channels = profile["channels"]
        .as_array_of_tables_mut()
        .context("missing target filters")?;
    let mut channel = toml_edit::Table::new();
    channel["name"] = toml_edit::value("rustaxa::rpc");
    channel["verbosity"] = toml_edit::value("DEBUG");
    channels.push(channel);
    profile["outputs"][1]["file_name"] = toml_edit::value("reloaded_%5N.log");
    let changed = changed.to_string();
    let pending = config.with_extension("new");
    fs::write(&pending, &changed)?;
    fs::rename(&pending, &config)?;
    check_reload(&node, 0)?;
    ensure!(request_records(&node, "Rustaxa_N1_")?.is_empty());

    fs::write(&pending, "[logging\n")?;
    fs::rename(&pending, &config)?;
    poll(Duration::from_secs(10), || {
        Ok(process
            .output()?
            .contains(r#""log_reload_failed""#)
            .then_some(()))
    })?;
    let count = request_records(&node, "reloaded_")?.len();
    check_reload(&node, count)?;
    ensure!(rpc(7777, "eth_blockNumber", json!([]))? == "0x0");
    process.stop(true)?;
    let output = process.output()?;
    ensure!(output.lines().any(|line| line == "Rustaxa node started"));
    ensure!(output.lines().any(|line| line == "Rustaxa node exited"));
    ensure!(!output.contains(REQUEST_ID));

    fs::write(&pending, changed)?;
    fs::rename(&pending, config)?;
    let count = request_records(&node, "reloaded_")?.len();
    let mut process = launch(run, &node, "logging-restart", "data", &["wallet.json"], &[])?;
    process.ready(7777)?;
    check_reload(&node, count)?;
    process.stop(true)?;
    ensure!(!process.output()?.contains(REQUEST_ID));
    Ok(())
}

fn endpoints(enabled: &[u16]) -> Result<()> {
    poll(Duration::from_secs(15), || {
        Ok(enabled
            .iter()
            .all(|port| connect(*port).is_ok())
            .then_some(()))
    })
    .with_context(|| format!("expected listeners {enabled:?}"))?;
    for port in PORTS {
        ensure!(
            enabled.contains(&port) == connect(port).is_ok(),
            "unexpected listener state for {port}"
        );
    }
    if enabled.contains(&7777) {
        state(false)?;
    }
    if enabled.contains(&8777) {
        WebSocket::open(8777)?;
    }
    if enabled.contains(&9777) {
        let (status, response) = http(
            9777,
            "POST",
            "/",
            &json!({"query":"{ __typename }"}).to_string(),
        )?;
        let response: Value = serde_json::from_slice(&response)?;
        ensure!(status == 200 && response["data"]["__typename"].is_string());
    }
    if enabled.contains(&8888) {
        poll(Duration::from_secs(6), || {
            let (status, response) = http(8888, "GET", "/metrics", "")?;
            Ok((status == 200
                && String::from_utf8_lossy(&response).contains("network_peers_count"))
            .then_some(()))
        })?;
    }
    Ok(())
}

const REQUEST_ID: &str = "request-id-excluded-from-logs";

fn send_marker() -> Result<()> {
    let mut payload = request("eth_blockNumber", json!([]));
    payload["id"] = json!(REQUEST_ID);
    let (status, _) = http(7777, "POST", "/", &payload.to_string())?;
    ensure!(status == 200);
    Ok(())
}

fn request_records(node: &Path, prefix: &str) -> Result<Vec<Value>> {
    let records = log_records(node, prefix, "rustaxa::rpc", "request_completed")?;
    Ok(records
        .into_iter()
        .filter(|record| record["fields"]["rpc_method"] == "eth_blockNumber")
        .collect())
}

fn check_reload(node: &Path, previous: usize) -> Result<()> {
    poll(Duration::from_secs(10), || {
        send_marker()?;
        let records = request_records(node, "reloaded_")?;
        for record in &records {
            ensure!(
                record["level"] == "DEBUG"
                    && record["fields"]["outcome"] == "success"
                    && record["fields"]["status"] == 200
                    && record["fields"]["elapsed_ms"].is_u64()
                    && !record.to_string().contains(REQUEST_ID)
            );
        }
        Ok((records.len() > previous).then_some(()))
    })
    .context("the reloaded sink missed an HTTP completion")
}
