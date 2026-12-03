use super::*;

pub fn cli(run: &Run) -> Result<()> {
    let commands = run.work.join("commands");
    fs::create_dir(&commands)?;
    ensure!(
        run.invoke(&commands, "help", &["--help"], None)?
            .to_lowercase()
            .contains("usage")
    );
    let version = json_output(&run.invoke(&commands, "version", &["--version"], None)?)?;
    let manifest = fs::read_to_string(Path::new(REPO).join("crates/rustaxad/Cargo.toml"))?
        .parse::<toml_edit::DocumentMut>()?;
    ensure!(version["version"].as_str() == manifest["package"]["version"].as_str());
    let revision = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(REPO)
        .output()?;
    ensure!(
        revision.status.success()
            && version["git_commit_hash"] == String::from_utf8(revision.stdout)?.trim()
    );
    for (label, args, marker) in [
        ("unknown-command", &["--command", "unknown"][..], "command"),
        ("unknown-option", &["--unknown-option"], "option"),
        (
            "conflicting-selectors",
            &["--chain", "devnet", "--chain-id", "843"],
            "chain",
        ),
        ("unknown-plugin", &["--plugins", "absent"], "plugin"),
    ] {
        run.invoke(&commands, label, args, Some(marker))?;
    }
    let wallet = read_json(&run.seed()?.join("wallet.json"))?;
    for (name, secret, lengths) in [
        (
            "account",
            "node_secret",
            &[
                ("node_address", 40),
                ("node_public", 128),
                ("node_secret", 64),
            ][..],
        ),
        (
            "vrf",
            "vrf_secret",
            &[("vrf_public", 64), ("vrf_secret", 128)][..],
        ),
    ] {
        let utility = |label, key: Option<&str>| -> Result<Value> {
            let mut args = vec!["--command", name];
            args.extend(key);
            let output = run.invoke(&commands, label, &args, None)?;
            fs::remove_file(commands.join(format!("{label}.stdout")))?;
            let lines = output
                .lines()
                .filter(|line| line.starts_with('"'))
                .collect::<Vec<_>>();
            let fields: Value = serde_json::from_str(&format!("{{{}}}", lines.join(",")))?;
            ensure!(
                fields
                    .as_object()
                    .is_some_and(|fields| fields.len() == lengths.len()),
                "unexpected key fields"
            );
            for (field, length) in lengths {
                let value = fields[field].as_str().context("missing key field")?;
                ensure!(
                    value.len() == *length && hex::decode(value).is_ok(),
                    "invalid {field}"
                );
            }
            Ok(fields)
        };
        let generated = utility("generate", None)?;
        ensure!(generated == utility("derive", generated[secret].as_str())?);
        let known = wallet[secret]
            .as_str()
            .context("missing fixture key")?
            .trim_start_matches("0x");
        let derived = utility("derive-fixture", Some(known))?;
        for (field, _) in lengths {
            ensure!(
                derived[field].as_str()
                    == wallet[field]
                        .as_str()
                        .map(|value| value.trim_start_matches("0x")),
                "derived {field} differs from fixture"
            );
        }
        let invalid = format!("invalid-wallet-key-{}", &known[..15]);
        let diagnostic = run.invoke(
            &commands,
            "invalid",
            &["--command", name, &invalid],
            Some("invalid"),
        )?;
        ensure!(
            !diagnostic.contains(&invalid) && !diagnostic.contains(&known[..15]),
            "invalid key leaked"
        );
    }
    ensure!(
        INPUTS.iter().all(|name| !commands.join(name).exists()
            && !run.work.join("home/.rustaxa").join(name).exists())
    );

    for extra in [
        &["--rebuild-db"][..],
        &["--rebuild-db-period", "1"],
        &["--revert-to-period", "1"],
        &["--migrate-only"],
        &["--migrate-receipts-by-period"],
    ] {
        let node = run.seeded_node(&extra[0][2..])?;
        let before = snapshot(&node.join("data/db"))?;
        refused(
            run,
            &node,
            "maintenance",
            "data",
            &["wallet.json"],
            extra,
            "PRODUCTION_EXISTING_STATE_REQUIRED",
        )?;
        ensure!(snapshot(&node.join("data/db"))? == before);
    }
    for (flag, selected) in [("--destroy-db", "db"), ("--rebuild-network", "net")] {
        for mode in ["none", "valid", "invalid", "incompatible"] {
            let node = run.seeded_node(&format!("{}-{mode}", &flag[2..]))?;
            for root in ["selected", "unselected"] {
                for name in ["db", "net"] {
                    let dir = node.join(root).join(name);
                    fs::create_dir_all(&dir)?;
                    fs::write(dir.join("sentinel"), name)?;
                }
            }
            symlink(
                node.join("unselected").join(selected),
                node.join("selected").join(selected).join("other-root"),
            )?;
            let mut args = vec![
                "--config",
                "config.toml",
                "--wallet",
                "wallet.json",
                "--genesis",
                "genesis.json",
                "--data-dir",
                "selected",
            ];
            if mode != "incompatible" {
                args.extend(["--command", "config"]);
            }
            if mode != "none" {
                args.push(flag);
            }
            if mode == "invalid" {
                fs::write(node.join("config.toml"), "[network\n")?;
            }
            if mode == "incompatible" {
                args.push("--rebuild-db");
            }
            let reject = match mode {
                "invalid" => Some("TOML"),
                "incompatible" => Some("PRODUCTION_EXISTING_STATE_REQUIRED"),
                _ => None,
            };
            run.invoke(&node, "command", &args, reject)?;
            for root in ["selected", "unselected"] {
                for name in ["db", "net"] {
                    let dir = node.join(root).join(name);
                    if root == "selected" && mode == "valid" && name == selected {
                        ensure!(!dir.exists());
                    } else {
                        ensure!(fs::read_to_string(dir.join("sentinel"))? == name);
                    }
                }
            }
        }
    }
    let node = run.seeded_node("destroy-start")?;
    fs::copy(operator_fixture(GENESIS), node.join("genesis.json"))?;
    for root in ["selected/db", "unselected/db", "unselected/net"] {
        fs::create_dir_all(node.join(root))?;
        fs::write(node.join(root).join("sentinel"), root)?;
    }
    symlink(
        node.join("unselected/db"),
        node.join("selected/db/other-root"),
    )?;
    observe(
        run,
        &node,
        "destroy",
        "selected",
        &["wallet.json"],
        &["--destroy-db"],
        true,
    )?;
    ensure!(!node.join("selected/db/sentinel").exists());
    for root in ["unselected/db", "unselected/net"] {
        ensure!(fs::read_to_string(node.join(root).join("sentinel"))? == root);
    }
    Ok(())
}
