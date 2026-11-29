use super::*;

const QUALIFIED: &str = include_str!(
    "../../../../../tests/py/fixtures/node_configuration/qualified_devnet_genesis.json"
);
const REFERENCE: &str = include_str!(
    "../../../../../tests/py/fixtures/node_configuration/qualified_devnet_identity.json"
);

#[test]
fn qualified_genesis_matches_reference_bytes_and_hashes() {
    let input = serde_json::from_str(QUALIFIED).unwrap();
    let reference: Value = serde_json::from_str(REFERENCE).unwrap();
    let selected = Genesis::select(&input).unwrap();
    assert_eq!(
        hex::encode(selected.canonical_bytes()),
        reference["genesis_rlp"]
    );
    assert_eq!(
        hex::encode(selected.storage_hash()),
        reference["storage_genesis_hash"]
    );
    assert_eq!(
        hex::encode(selected.dag_hash()),
        reference["dag_genesis_hash"]
    );
}

#[test]
fn changed_balance_changes_storage_hash_and_only_the_selected_preset_supplies_forks() {
    let mut input: Value = serde_json::from_str(QUALIFIED).unwrap();
    let selected = Genesis::select(&input).unwrap();
    input["hardforks"]["ficus_hf"]["block_num"] = 150.into();
    let refreshed = Genesis::select(&input).unwrap();
    assert_eq!(selected.canonical_bytes(), refreshed.canonical_bytes());
    assert_eq!(selected.forks.ficus, refreshed.forks.ficus);
    input["initial_balances"]["0x1111111111111111111111111111111111111111"] = "0x11".into();
    let changed = Genesis::select(&input).unwrap();
    assert_ne!(selected.storage_hash(), changed.storage_hash());
    assert_eq!(selected.dag_hash(), changed.dag_hash());
}
