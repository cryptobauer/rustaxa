use super::*;

fn version() -> StartupVersion {
    StartupVersion {
        schema_major: 1,
        schema_minor: 2,
        major: 1,
        minor: 14,
        patch: 1,
        network: 6,
    }
}

#[test]
fn rejected_account_command_erases_positional_keys() {
    let mut args = [
        b"--command=account".to_vec(),
        b"malformed-private-input".to_vec(),
    ];
    let error = resolve_process_arguments(&mut args, "{}", 32, version())
        .err()
        .unwrap();
    assert!(!error.to_string().contains("private"));
    assert!(args.iter().flatten().all(|byte| *byte == 0));
}

#[test]
fn rejected_process_invocation_clears_attached_and_separate_key_bytes() {
    let mut args = [
        b"--unexpected".to_vec(),
        b"--node-secret".to_vec(),
        vec![b'a'; 64],
        [b"--vrf-secret=".as_slice(), &[b'b'; 128]].concat(),
        b"--wallet".to_vec(),
        b"wallet.json".to_vec(),
    ];
    let error = resolve_process_arguments(&mut args, "{}", 32, version())
        .err()
        .unwrap();
    assert_eq!(
        error.to_string(),
        "unsupported option for the qualified TOML node start"
    );
    assert!(args[2].iter().all(|byte| *byte == 0));
    assert!(
        args[3][b"--vrf-secret=".len()..]
            .iter()
            .all(|byte| *byte == 0)
    );
    assert_eq!(args[5], b"wallet.json");
}

#[test]
fn rejected_multivalue_key_options_erase_all_their_operands() {
    let mut words = [
        "--node-secret",
        "first",
        "second",
        "--vrf-secret=third",
        "fourth",
        "--wallet",
        "file",
    ]
    .map(|word| word.as_bytes().to_vec());
    let error = resolve_process_arguments(&mut words, "{}", 4, version())
        .err()
        .unwrap();
    assert_eq!(error.to_string(), "--node-secret requires one value");
    for index in [1, 2, 4] {
        assert!(words[index].iter().all(|byte| *byte == 0));
    }
    assert!(
        words[3][b"--vrf-secret=".len()..]
            .iter()
            .all(|byte| *byte == 0)
    );
    assert_eq!(words[6], b"file");
}

#[test]
fn config_command_commits_files_and_node_command_alone_yields_startup() {
    let directory = tempfile::tempdir().unwrap();
    let path = |file: &str| directory.path().join(file);
    let invoke = |command: &str| {
        let mut words = [
            format!("--command={command}"),
            format!("--config={}", path("config.toml").display()),
            format!("--genesis={}", path("genesis.json").display()),
            format!("--wallet={}", path("wallet.json").display()),
            format!("--data-dir={}", path("data").display()),
            format!("--node-secret={}", "55".repeat(32)),
        ]
        .map(String::into_bytes);
        let result = resolve_process_arguments(&mut words, "{}", 4, version()).unwrap();
        assert_eq!(words[0], format!("--command={command}").as_bytes());
        assert!(
            words[5][b"--node-secret=".len()..]
                .iter()
                .all(|byte| *byte == 0)
        );
        result
    };
    assert!(invoke("config").is_none());
    assert!(
        ["config.toml", "genesis.json", "wallet.json"]
            .iter()
            .all(|name| path(name).is_file())
    );
    assert!(!path("data/db").exists());
    let mut node = invoke("node").unwrap();
    assert_eq!(node.host_settings().wallets.len(), 1);
    #[cfg(feature = "legacy_cxx")]
    {
        let mut startup = invoke("node").unwrap();
        let mut key = [0; 32];
        assert!(startup.take_node_key(0, &mut key[..31]).is_err());
        assert!(startup.take_node_key(1, &mut key).is_err());
        startup.take_node_key(0, &mut key).unwrap();
        assert_eq!(key, [0x55; 32]);
        assert!(startup.take_node_key(0, &mut key).is_err());
        assert!(startup.take_node_keys().is_err());
    }
    let keys = node.take_node_keys().unwrap();
    assert_eq!(keys.len(), 1);
    assert!(keys[0].iter().all(|&byte| byte == 0x55));
    assert!(node.take_node_keys().is_err());
    assert!(node.take_production_startup().is_ok());
    assert!(node.take_production_startup().is_err());
}

#[test]
fn cargo_rejects_explicit_light_without_writes_or_removals() {
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config.toml");
    let genesis = directory.path().join("genesis.json");
    let wallet = directory.path().join("wallet.json");
    let data = directory.path().join("data");
    let db = data.join("db");
    let net = data.join("net");
    std::fs::create_dir_all(&db).unwrap();
    std::fs::create_dir_all(&net).unwrap();
    std::fs::write(db.join("sentinel"), b"store").unwrap();
    std::fs::write(net.join("sentinel"), b"peers").unwrap();
    let template =
        crate::presets::node_template(crate::presets::named_chain("devnet").unwrap());
    let run = |options: &[&str]| {
        let mut words = vec![
            "--command=config".into(),
            format!("--config={}", config.display()),
            format!("--genesis={}", genesis.display()),
            format!("--wallet={}", wallet.display()),
            format!("--data-dir={}", data.display()),
            "--destroy-db".into(),
            "--rebuild-network".into(),
        ];
        words.extend(options.iter().copied().map(str::to_owned));
        let mut words: Vec<_> = words.into_iter().map(String::into_bytes).collect();
        let result = resolve_process_arguments(&mut words, "{}", 32, version());
        result.err().expect("local Light must fail")
    };

    for (input, options) in [
        (template.to_owned(), &["--light"][..]),
        (template.to_owned(), &["--plugins", "RPC", "light"][..]),
        (format!("is_light_node = true\n{template}"), &[][..]),
        (r#"{"is_light_node":true}"#.into(), &[][..]),
    ] {
        std::fs::write(&config, &input).unwrap();
        let error = run(options);
        assert!(
            error
                .to_string()
                .contains(crate::services::UNSUPPORTED_LIGHT),
            "{error}"
        );
        assert_eq!(std::fs::read_to_string(&config).unwrap(), input);
        assert!(!genesis.exists());
        assert!(!wallet.exists());
        assert_eq!(std::fs::read(db.join("sentinel")).unwrap(), b"store");
        assert_eq!(std::fs::read(net.join("sentinel")).unwrap(), b"peers");
    }
}

#[test]
fn cargo_accepts_disabled_light_settings_without_activating_a_plugin() {
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config.toml");
    let genesis = directory.path().join("genesis.json");
    let wallet = directory.path().join("wallet.json");
    let data = directory.path().join("data");
    let template =
        crate::presets::node_template(crate::presets::named_chain("devnet").unwrap());
    std::fs::write(&config, format!("is_light_node = false\n{template}")).unwrap();
    let mut words = [
        format!("--config={}", config.display()),
        format!("--genesis={}", genesis.display()),
        format!("--wallet={}", wallet.display()),
        format!("--data-dir={}", data.display()),
        "--chain=devnet".into(),
        "--light.history=1".into(),
        "--light.no_state_db_pruning".into(),
        "--light.no_live_cleanup".into(),
    ]
    .map(String::into_bytes);
    let node = resolve_process_arguments(&mut words, "{}", 32, version())
        .unwrap()
        .unwrap();
    assert_eq!(node.host_settings().plugins.active, ["RPC"]);
    assert_eq!(node.host_settings().plugins.light_history, 0);
}

#[test]
fn light_uses_host_retention_after_full_node_bootstrap() {
    let fixtures =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/py/fixtures/node_configuration");
    let temp = tempfile::tempdir().unwrap();
    let wallet = temp.path().join("wallet.json");
    std::fs::write(
        &wallet,
        serde_json::json!({
            "node_secret": hex::encode([0x55; 32]),
            "vrf_secret": hex::encode([1; 32]) +
                "8a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f6f5c"
        })
        .to_string(),
    )
    .unwrap();
    let start = |options: &[&str]| {
        let mut args = vec![
            format!(
                "--config={}",
                fixtures.join("qualified_devnet.toml").display()
            ),
            format!(
                "--genesis={}",
                fixtures.join("qualified_devnet_genesis.json").display()
            ),
            format!("--wallet={}", wallet.display()),
        ];
        args.extend(options.iter().map(|s| s.to_string()));
        resolve_existing_node(
            &mut args,
            "data",
            32,
            StartupVersion {
                schema_major: 1,
                schema_minor: 2,
                major: 1,
                minor: 14,
                patch: 1,
                network: 6,
            },
        )
        .map(Option::unwrap)
    };
    for (flags, names, history) in [
        (&[][..], &["RPC"][..], 0),
        (&["--light"][..], &["RPC", "light"][..], 61_714),
        (&["--plugins", "light"][..], &["light"][..], 61_714),
        (
            &[
                "--plugins",
                "light",
                "RPC",
                "--light",
                "--light.history=61714",
            ][..],
            &["RPC", "light"][..],
            61_714,
        ),
        (
            &["--light", "--light.history=4294967295"][..],
            &["RPC", "light"][..],
            u64::from(u32::MAX),
        ),
    ] {
        let mut startup = start(flags).unwrap();
        assert_eq!(startup.public.plugins.active, names);
        assert_eq!(startup.public.plugins.light_history, history);
        let (selected, _, _) = startup.take_production_startup().unwrap().into_parts();
        assert!(!selected.bootstrap().pbft_config.is_light_node);
        assert_eq!(selected.bootstrap().pbft_config.light_node_history, 0);
        assert!(!selected.bootstrap().gas_pricer_config.is_light_node);
    }
    let selected = start(&[
        "--rpc.debug",
        "--rpc.enable-test-rpc",
        "--rpc.threads=20",
        "--light.no_state_db_pruning",
        "--light.no_live_cleanup",
    ])
    .unwrap();
    assert!(selected.public.plugins.test_rpc && selected.public.plugins.debug_rpc);
    assert!(!selected.public.plugins.state_db_pruning && !selected.public.plugins.live_cleanup);
    assert_eq!(selected.public.network.rpc[0].threads, 20);
    assert_eq!(
        start(&["--rpc.threads=0"]).unwrap().public.network.rpc[0].threads,
        2
    );
    for flags in [
        &["--light", "--light.history=61713"][..],
        &["--light.history=4294967296"],
        &["--rpc.threads=21"],
        &["--rpc.threads=-1"],
        &["--plugins", "unknown"],
        &["--plugins"],
    ] {
        assert!(start(flags).is_err(), "{flags:?}");
    }
}
