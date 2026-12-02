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
            "NETWORK:INFO",
        ],
    )?;
    endpoints(&[10012, 7777, 8777, 9777, 6777, 8888])?;
    process.stop(true)?;
    ensure!(
        process
            .output()?
            .contains("Adding boot node:127.0.0.1:10022")
    );
    ensure!(fs::read(config)? == initial);
    let mut process = launch(run, &node, "network-restart", "data", &["wallet.json"], &[])?;
    endpoints(&PORTS)?;
    ensure!(connect(10012).is_err());
    process.stop(true)?;

    let node = run.seeded_node("logging")?;
    let config = node.join("config.toml");
    let before = fs::read_to_string(&config)?;
    let mut process = launch(run, &node, "logging", "data", &["wallet.json"], &[])?;
    process.ready(7777)?;
    ensure!(log_count(&node, "Taraxa_N1_", "Taraxa HttpServer started")? != 0);
    send_marker("before-reload")?;
    ensure!(log_count(&node, "Taraxa_N1_", "before-reload")? == 0);
    fs::write(&config, "[logging\n")?;
    poll(Duration::from_secs(10), || {
        Ok(process
            .output()?
            .contains("Logging reload failed")
            .then_some(()))
    })?;
    ensure!(rpc(7777, "eth_blockNumber", json!([]))? == "0x4");
    let count = log_count(&node, "Taraxa_N1_", "HttpConnection connection read fail")?;
    connect(7777)?;
    poll(Duration::from_secs(3), || {
        Ok(
            (log_count(&node, "Taraxa_N1_", "HttpConnection connection read fail")? > count)
                .then_some(()),
        )
    })?;
    let changed = before
        .replace(
            "name = \"SUMMARY\"\nverbosity = \"INFO\"",
            "name = \"HTTP\"\nverbosity = \"DEBUG\"",
        )
        .replace("Taraxa_N1_%m%d%Y_%H%M%S_%5N.log", "reloaded_%5N.log");
    let pending = config.with_extension("new");
    fs::write(&pending, changed)?;
    fs::rename(pending, config)?;
    check_reload(&node, "live-reload")?;
    process.stop(true)?;
    let mut process = launch(run, &node, "logging-restart", "data", &["wallet.json"], &[])?;
    endpoints(&PORTS)?;
    check_reload(&node, "restart-reload")?;
    process.stop(true)?;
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

fn log_count(node: &Path, prefix: &str, marker: &str) -> Result<usize> {
    let mut count = 0;
    for file in fs::read_dir(node.join("data/logs"))? {
        let file = file?;
        if file.file_name().to_string_lossy().starts_with(prefix) {
            count += String::from_utf8_lossy(&fs::read(file.path())?)
                .matches(marker)
                .count();
        }
    }
    Ok(count)
}

fn send_marker(marker: &str) -> Result<()> {
    let mut payload = request("eth_blockNumber", json!([]));
    payload["id"] = json!(marker);
    let (status, _) = http(7777, "POST", "/", &payload.to_string())?;
    ensure!(status == 200);
    Ok(())
}

fn check_reload(node: &Path, marker: &str) -> Result<()> {
    poll(Duration::from_secs(10), || {
        send_marker(marker)?;
        Ok((log_count(node, "reloaded_", marker)? != 0).then_some(()))
    })
    .with_context(|| format!("the file sink missed {marker}"))
}
