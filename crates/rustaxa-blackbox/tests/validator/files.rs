use super::*;

fn generate(
    run: &Run,
    path: &Path,
    label: &str,
    extra: &[&str],
    reject: Option<&str>,
) -> Result<()> {
    let args = [
        "--command",
        "config",
        "--config",
        "config.toml",
        "--wallet",
        "wallet.json",
        "--genesis",
        "genesis.json",
    ];
    run.invoke(path, label, &[&args[..], extra].concat(), reject)?;
    Ok(())
}

fn wallet_identity(path: &Path) -> Result<[String; 2]> {
    ensure!(
        path.metadata()?.permissions().mode() & 0o777 == 0o600,
        "wallet mode differs"
    );
    let wallet = read_json(path)?;
    let key = |field| -> Result<String> {
        Ok(wallet[field]
            .as_str()
            .context("missing wallet key")?
            .trim_start_matches("0x")
            .into())
    };
    let node = key("node_secret")?;
    let vrf = key("vrf_secret")?;
    let public = key("vrf_public")?;
    ensure!(hex::decode(&node)?.len() == 32 && hex::decode(&vrf)?.len() == 64);
    ensure!(node != vrf[..64] && vrf[64..] == public);
    Ok([node, vrf])
}

pub fn files(run: &Run) -> Result<()> {
    run.invoke(&run.work, "passwd-home", &["--command", "config"], None)?;
    let home = run.work.join("home/.rustaxa");
    ensure!(INPUTS.iter().all(|name| home.join(name).is_file()));
    ensure!(
        read_json(&home.join("genesis.json"))?["chain_id"] == 841 && !home.join("data/db").exists()
    );

    let node = run.work.join("generated");
    fs::create_dir(&node)?;
    let args = [
        "--command",
        "config",
        "--chain-id",
        "7777",
        "--config",
        "node/config.toml",
        "--genesis",
        "chain/genesis.json",
        "--wallet",
        "first/wallet.json",
        "second/wallet.json",
    ];
    run.invoke(&node, "custom", &args, None)?;
    let generated = [
        "node/config.toml",
        "chain/genesis.json",
        "first/wallet.json",
        "second/wallet.json",
    ];
    let mut a = wallet_identity(&node.join(generated[2]))?;
    let mut b = wallet_identity(&node.join(generated[3]))?;
    ensure!(a[0] != b[0] && a[1] != b[1]);
    for (index, missing) in generated.iter().enumerate() {
        fs::remove_file(node.join(missing))?;
        run.invoke(&node, "regenerate", &args, None)?;
        ensure!(
            node.join(missing).is_file()
                && read_json(&node.join(generated[1]))?["chain_id"] == 7777
        );
        let current_a = wallet_identity(&node.join(generated[2]))?;
        let current_b = wallet_identity(&node.join(generated[3]))?;
        if index == 2 {
            ensure!(a[0] != current_a[0] && a[1] != current_a[1]);
        } else {
            ensure!(a == current_a);
        }
        if index == 3 {
            ensure!(b[0] != current_b[0] && b[1] != current_b[1]);
        } else {
            ensure!(b == current_b);
        }
        a = current_a;
        b = current_b;
    }
    ensure!(!node.join("data/db").exists());
    fs::remove_file(node.join(generated[1]))?;
    fs::remove_file(node.join(generated[2]))?;
    fs::create_dir_all(node.join("data/db/state_db"))?;
    let transient = "4".repeat(64);
    run.invoke(
        &node,
        "missing-genesis-wallet",
        &[
            &args[2..],
            &["--data-dir", "data", "--node-secret", &transient],
        ]
        .concat(),
        Some("PRODUCTION_PRIMARY_PATH_MISSING"),
    )?;
    ensure!(read_json(&node.join(generated[1]))?["chain_id"] == 7777);
    ensure!(wallet_identity(&node.join(generated[2]))?[0] != transient);
    ensure!(
        !node.join("data/db/db").exists()
            && fs::read_dir(node.join("data/db/state_db"))?
                .next()
                .is_none()
    );

    let node = run.seeded_node("qualified")?;
    let genesis = node.join("genesis.json");
    let wallet = node.join("wallet.json");
    let original = read_json(&genesis)?;
    let mut stale = original.clone();
    stale["hardforks"] = json!({"stale_operator_setting":1});
    write_json(&genesis, &stale)?;
    let config = node.join("config.toml");
    fs::write(
        &config,
        fs::read_to_string(&config)?.replace("final_chain_cache_in_blocks = 5\n", ""),
    )?;
    let before = inputs(&node, &["wallet.json"])?;
    let selected = observe(
        run,
        &node,
        "transient",
        "data",
        &["wallet.json"],
        &["--node-secret", &transient],
        false,
    )?;
    let original_identity = standard(run, &node, "unchanged")?;
    ensure!(
        inputs(&node, &["wallet.json"])? == before && selected.wallets != original_identity.wallets
    );
    fs::set_permissions(&wallet, fs::Permissions::from_mode(0o400))?;
    generate(
        run,
        &node,
        "explicit-update",
        &[
            "--chain",
            "mainnet",
            "--node-secret",
            &transient,
            "--data-dir",
            "data",
        ],
        None,
    )?;
    let written = fs::read_to_string(&config)?.parse::<toml_edit::DocumentMut>()?;
    ensure!(written["data_path"].as_str() == Some("data"));
    ensure!(
        read_json(&wallet)?["node_secret"]
            .as_str()
            .is_some_and(|key| key.trim_start_matches("0x") == transient)
    );
    let actual = read_json(&genesis)?;
    let preset =
        read_json(&Path::new(REPO).join("crates/rustaxa-config/assets/genesis/devnet.json"))?;
    ensure!(
        actual["hardforks"] == preset["hardforks"]
            && actual["initial_balances"] == original["initial_balances"]
    );
    ensure!(wallet.metadata()?.permissions().mode() & 0o777 == 0o400);
    ensure!(standard(run, &node, "updated-restart")?.wallets == selected.wallets);
    let restored = observe(
        run,
        &node,
        "overwrite",
        "data",
        &["wallet.json"],
        &["--overwrite-config", "--node-secret", &"5".repeat(64)],
        false,
    )?;
    ensure!(wallet.metadata()?.permissions().mode() & 0o777 == 0o400);
    ensure!(
        read_json(&wallet)?["node_secret"]
            .as_str()
            .is_some_and(|key| key.trim_start_matches("0x") == "5".repeat(64))
    );
    ensure!(standard(run, &node, "overwrite-restart")?.wallets == restored.wallets);
    fs::remove_file(&config)?;
    let before = [fs::read(&genesis)?, fs::read(&wallet)?];
    run.invoke(
        &node,
        "missing-config",
        &[
            "--config",
            "config.toml",
            "--genesis",
            "genesis.json",
            "--wallet",
            "wallet.json",
        ],
        Some("config.toml"),
    )?;
    ensure!(!config.exists() && [fs::read(&genesis)?, fs::read(&wallet)?] == before);

    let node = run.work.join("invalid-inputs");
    fs::create_dir(&node)?;
    let config = node.join("config.toml");
    let genesis = node.join("genesis.json");
    fs::copy(run.seed()?.join("genesis.json"), &genesis)?;
    for (text, diagnostic) in [
        ("[network\n".to_owned(), "TOML"),
        (
            fs::read_to_string(operator_fixture("qualified_devnet.toml"))?.replace(
                "file_name = \"Rustaxa_N1_%m%d%Y_%H%M%S_%5N.log\"",
                "file_name = \"\"",
            ),
            "log",
        ),
    ] {
        fs::write(&config, text)?;
        let before = [fs::read(&config)?, fs::read(&genesis)?];
        generate(run, &node, "invalid", &[], Some(diagnostic))?;
        ensure!(
            !node.join("wallet.json").exists()
                && [fs::read(&config)?, fs::read(&genesis)?] == before
        );
    }
    let invalid = run.work.join("invalid-preset");
    fs::create_dir(&invalid)?;
    generate(
        run,
        &invalid,
        "invalid-testnet",
        &["--chain", "testnet"],
        Some(""),
    )?;
    ensure!(INPUTS.iter().all(|name| !invalid.join(name).exists()));
    fs::remove_file(&config)?;
    let locked = node.join("read-only");
    fs::create_dir(&locked)?;
    let lock = locked.to_str().context("invalid lock path")?;
    mount(&["--bind", lock, lock])?;
    mount(&["-o", "remount,bind,ro", lock])?;
    let old_genesis = fs::read(&genesis)?;
    run.invoke(
        &node,
        "failed-write",
        &[
            "--command",
            "config",
            "--config",
            "config.toml",
            "--genesis",
            "genesis.json",
            "--wallet",
            "read-only/key.json",
        ],
        Some(""),
    )?;
    ensure!(
        !config.exists() && !locked.join("key.json").exists() && fs::read(genesis)? == old_genesis
    );
    ensure!(!node.join("data/db").exists());
    Ok(())
}
