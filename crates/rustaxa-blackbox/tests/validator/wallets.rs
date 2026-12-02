use super::*;

pub fn wallets(run: &Run) -> Result<()> {
    let public = [
        "8a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f6f5c",
        "8139770ea87d175f56a35466c34c7ecccb8d8a91b4ee37a25df60f5b8fc9b394",
        "ed4928c628d1c2c6eae90338905995612959273a5c63f93636c14614ac8737d1",
    ];
    let wallet = |byte: u8, index: usize| {
        json!({"node_secret":hex::encode([byte;32]),
        "vrf_secret":hex::encode([index as u8 + 1;32]) + public[index], "vrf_public":public[index]})
    };
    let a = wallet(0x55, 0);
    let b = wallet(0x44, 1);
    let c = wallet(0x88, 2);
    let prepare = |name: &str, a: &Value, b: &Value| -> Result<_> {
        let node = run.seeded_node(name)?;
        fs::remove_file(node.join("wallet.json"))?;
        for (file, value) in [("a.json", a), ("b.json", b)] {
            write_json(&node.join(file), value)?;
            fs::set_permissions(node.join(file), fs::Permissions::from_mode(0o600))?;
        }
        Ok(node)
    };
    let c_node = c["node_secret"].as_str().unwrap();
    let c_vrf = c["vrf_secret"].as_str().unwrap();
    let first = ["a.json", "b.json"];
    let mut observed = Vec::new();
    for (name, order, options) in [
        ("a-b", first, &[][..]),
        ("b-a", ["b.json", "a.json"], &[][..]),
        (
            "separate-node",
            first,
            &["--node-secret", c_node, &format!("--vrf-secret={c_vrf}")][..],
        ),
        (
            "attached-node",
            first,
            &[&format!("--node-secret={c_node}"), "--vrf-secret", c_vrf][..],
        ),
    ] {
        let node = prepare(name, &a, &b)?;
        let before = inputs(&node, &order)?;
        observed.push(observe(run, &node, name, "data", &order, options, false)?.wallets);
        ensure!(inputs(&node, &order)? == before);
    }
    observed[1].reverse();
    ensure!(observed[0] == observed[1] && observed[2] == observed[3]);
    ensure!(
        observed[0][1] == observed[2][1]
            && observed[0][0][0] != observed[2][0][0]
            && observed[2][0][2] == public[2]
    );
    for (name, valid, bad, diagnostic) in [
        (
            "duplicate-node",
            a.clone(),
            wallet(0x55, 1),
            "duplicate node key",
        ),
        (
            "duplicate-vrf",
            a.clone(),
            wallet(0x44, 0),
            "duplicate VRF key",
        ),
        (
            "empty-node",
            modified(&a, "node_secret", json!("")),
            b.clone(),
            "invalid node_secret",
        ),
        (
            "malformed-vrf",
            modified(&a, "vrf_secret", json!("invalid-wallet-key-value")),
            b.clone(),
            "invalid vrf_secret",
        ),
        (
            "wrong-vrf-half",
            modified(&a, "vrf_secret", json!("01".repeat(32) + public[2])),
            b.clone(),
            "VRF_WALLET_SEED_MISMATCH",
        ),
        (
            "wrong-node-public",
            modified(&a, "node_public", json!("00".repeat(64))),
            b.clone(),
            "node_public does not match",
        ),
        (
            "wrong-address",
            modified(&a, "node_address", json!("00".repeat(20))),
            b.clone(),
            "node_address does not match",
        ),
        (
            "wrong-vrf-public",
            modified(&a, "vrf_public", json!(public[2])),
            b,
            "vrf_public does not match",
        ),
    ] {
        let node = prepare(name, &valid, &bad)?;
        refused(run, &node, name, "data", &first, &[], diagnostic)?;
    }
    Ok(())
}

fn modified(value: &Value, field: &str, replacement: Value) -> Value {
    let mut value = value.clone();
    value[field] = replacement;
    value
}
