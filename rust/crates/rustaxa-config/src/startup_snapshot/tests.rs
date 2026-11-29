use super::*;
use crate::arguments::StartArgs;
use std::path::Path;

#[test]
fn qualified_snapshot_matches_all_fields_and_limits_from_the_native_projection() {
    let root =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/py/fixtures/node_configuration");
    let args = [
        format!("--config={}", root.join("qualified_devnet.toml").display()),
        format!(
            "--genesis={}",
            root.join("qualified_devnet_genesis.json").display()
        ),
        "--wallet=wallet.json".into(),
        "--data-dir=data".into(),
    ];
    let (node, paths) =
        NodeSettings::load(&StartArgs::parse(&args).unwrap(), Path::new("default"), 32).unwrap();
    let genesis = Genesis::load(&paths.genesis).unwrap();
    let reference: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(root.join("qualified_devnet_snapshot.json")).unwrap(),
    )
    .unwrap();
    let identity = SigningIdentity {
        wallet_index: 0,
        address: fixed_bytes(&reference["wallet"]["address"]),
        node_public_key: fixed_bytes(&reference["wallet"]["node_public_key"]),
        vrf_public_key: fixed_bytes(&reference["wallet"]["vrf_public_key"]),
    };
    let version = StartupVersion {
        schema_major: 1,
        schema_minor: 2,
        major: 1,
        minor: 14,
        patch: 1,
        network: 6,
    };
    let selected =
        SelectedProductionConfig::select(&genesis, &node, &paths, &version, vec![identity])
            .unwrap();
    assert_eq!(
        format!("{:#?}", selected.bootstrap()),
        reference["bootstrap"].as_str().unwrap()
    );
    assert_eq!(
        selected.transaction_max_gas(),
        reference["transaction_max_gas"]
    );
    assert_eq!(
        selected.transaction_min_gas_price(),
        reference["transaction_min_gas_price"]
    );
}

fn fixed_bytes<const N: usize>(value: &serde_json::Value) -> [u8; N] {
    let mut bytes = [0; N];
    hex::decode_to_slice(value.as_str().unwrap(), &mut bytes).unwrap();
    bytes
}
