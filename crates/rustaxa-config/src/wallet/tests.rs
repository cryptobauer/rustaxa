use super::*;
use crate::arguments::StartArgs;
use k256::ecdsa::signature::hazmat::PrehashSigner;
use rustaxa_vdf::vrf::{prove, verify_output};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn load_ordered(paths: &[PathBuf], keys: WalletOverrides<'_>) -> Result<Vec<Wallet>> {
    let fixtures =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/node_configuration");
    let flags = StartArgs {
        config: Some(fixtures.join("qualified_devnet.toml")),
        genesis: Some(fixtures.join("qualified_devnet_genesis.json")),
        wallets: paths.to_vec(),
        keys,
        ..StartArgs::default()
    };
    Ok(crate::operator_files::prepare(&flags, Path::new("data"), 32)?.wallets)
}

#[test]
fn wallet_derives_public_identity_and_validates_the_vrf_public_half() {
    let public = "8a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f6f5c";
    let mut vrf_secret = [0; 64];
    vrf_secret[..32].fill(1);
    read_hex(public, &mut vrf_secret[32..], "test key").unwrap();
    let node_secret = [0x55; 32];
    let mut input = serde_json::json!({
        "node_secret": hex::encode(node_secret),
        "vrf_secret": hex::encode(vrf_secret),
        "vrf_public": public,
        "node_address": "e1fae9b4fab2f5726677ecfa912d96b0b683e6a9",
    });
    let wallet =
        Wallet::parse(input.to_string().as_bytes(), 0, WalletOverrides::default()).unwrap();
    assert_eq!(wallet.identity.wallet_index, 0);
    let proof = prove(wallet.vrf_secret.as_slice(), &[0, 255, 48, 0]).unwrap();
    assert!(
        verify_output(&wallet.identity.vrf_public_key, &proof, &[0, 255, 48, 0])
            .unwrap()
            .is_some()
    );

    vrf_secret[63] ^= 1;
    input["vrf_secret"] = hex::encode(vrf_secret).into();
    let reject = Wallet::parse(input.to_string().as_bytes(), 0, WalletOverrides::default())
        .err()
        .unwrap();
    assert_eq!(reject.to_string(), "VRF_WALLET_SEED_MISMATCH");
}

const PUBLIC_KEYS: [&str; 3] = [
    "8a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f6f5c",
    "8139770ea87d175f56a35466c34c7ecccb8d8a91b4ee37a25df60f5b8fc9b394",
    "ed4928c628d1c2c6eae90338905995612959273a5c63f93636c14614ac8737d1",
];

fn document(node: u8, vrf: usize) -> serde_json::Value {
    serde_json::json!({
        "node_secret": hex::encode([node; 32]),
        "vrf_secret": hex::encode([vrf as u8 + 1; 32]) + PUBLIC_KEYS[vrf],
        "vrf_public": PUBLIC_KEYS[vrf],
    })
}

#[test]
fn wallet_order_and_first_only_overrides_reach_the_indexed_keys() {
    let root = tempfile::tempdir().unwrap();
    let a = root.path().join("a.json");
    let b = root.path().join("b.json");
    fs::write(&a, document(0x55, 0).to_string()).unwrap();
    fs::write(&b, document(0x66, 1).to_string()).unwrap();
    let ab = load_ordered(&[a.clone(), b.clone()], WalletOverrides::default()).unwrap();
    let ba = load_ordered(&[b.clone(), a.clone()], WalletOverrides::default()).unwrap();
    assert_eq!(ab[0].identity.address, ba[1].identity.address);
    assert_eq!(ab[1].identity.address, ba[0].identity.address);
    assert_ne!(ab[0].identity.address, ab[1].identity.address);
    let third = document(0x77, 2);
    let replaced = load_ordered(
        &[a.clone(), b],
        WalletOverrides {
            node: third["node_secret"].as_str(),
            vrf: third["vrf_secret"].as_str(),
        },
    )
    .unwrap();
    assert_ne!(ab[0].identity.address, replaced[0].identity.address);
    assert_eq!(
        hex::encode(replaced[0].identity.vrf_public_key),
        PUBLIC_KEYS[2]
    );
    assert_eq!(ab[1].identity, replaced[1].identity);
    assert_eq!(
        fs::read_to_string(a).unwrap(),
        document(0x55, 0).to_string()
    );
    for wallets in [ab, ba, replaced] {
        for (index, wallet) in wallets.iter().enumerate() {
            assert_eq!(wallet.identity.wallet_index, index as u64);
            let message = [0, 255, 48, 0];
            let proof = prove(wallet.vrf_secret.as_slice(), &message).unwrap();
            assert!(
                verify_output(&wallet.identity.vrf_public_key, &proof, &message)
                    .unwrap()
                    .is_some()
            );
            let key = SigningKey::from_slice(wallet.node_secret.as_slice()).unwrap();
            let (signature, recovery) = key.sign_prehash(&[42; 32]).unwrap();
            let recovered =
                k256::ecdsa::VerifyingKey::recover_from_prehash(&[42; 32], &signature, recovery)
                    .unwrap();
            assert_eq!(
                &recovered.to_sec1_point(false).as_bytes()[1..],
                &wallet.identity.node_public_key
            );
        }
    }
}

#[test]
fn wallet_refusals_do_not_echo_input_secrets() {
    let root = tempfile::tempdir().unwrap();
    let a = root.path().join("a.json");
    let b = root.path().join("b.json");
    fs::write(&a, document(0x55, 0).to_string()).unwrap();
    for (other, expected) in [
        (document(0x55, 1), "duplicate node key"),
        (document(0x66, 0), "duplicate VRF key"),
    ] {
        fs::write(&b, other.to_string()).unwrap();
        let reject = load_ordered(&[a.clone(), b.clone()], WalletOverrides::default())
            .err()
            .unwrap();
        assert!(format!("{reject:#}").contains(expected));
    }
    for (field, input) in [
        ("node_secret", String::new()),
        ("vrf_secret", "invalid character".into()),
        ("node_public", "00".repeat(64)),
        ("node_address", "00".repeat(20)),
        ("vrf_public", PUBLIC_KEYS[1].into()),
    ] {
        let mut wallet = document(0x55, 0);
        let actual_node_key = wallet["node_secret"].as_str().unwrap().to_owned();
        wallet[field] = input.into();
        let rejected = Wallet::parse(wallet.to_string().as_bytes(), 0, WalletOverrides::default())
            .err()
            .unwrap();
        let message = format!("{rejected:#}");
        assert!(message.contains(field));
        assert!(!message.contains(&actual_node_key));
    }
}

#[test]
fn generated_wallets_use_independent_keys_and_load_all_public_fields() {
    let first = Wallet::generate(0, WalletOverrides::default()).unwrap();
    let second = Wallet::generate(1, WalletOverrides::default()).unwrap();
    assert_ne!(first.identity.address, second.identity.address);
    assert_ne!(
        first.identity.vrf_public_key,
        second.identity.vrf_public_key
    );
    for wallet in [first, second] {
        assert!(wallet.node_secret.as_slice() != &wallet.vrf_secret[..32]);
        let bytes = wallet.to_json().unwrap();
        let fields: WalletFile<'_> = serde_json::from_slice(&bytes).unwrap();
        assert!(
            fields.node_public.is_some()
                && fields.node_address.is_some()
                && fields.vrf_public.is_some()
        );
        let loaded = Wallet::parse(
            &bytes,
            wallet.identity.wallet_index,
            WalletOverrides::default(),
        )
        .unwrap();
        assert_eq!(loaded.identity, wallet.identity);
        let proof = prove(loaded.vrf_secret.as_slice(), b"wallet generation").unwrap();
        assert!(
            verify_output(
                &wallet.identity.vrf_public_key,
                &proof,
                b"wallet generation"
            )
            .unwrap()
            .is_some()
        );
    }
}

#[test]
fn explicit_update_preserves_metadata_and_the_other_key() {
    let original = Wallet::generate(0, WalletOverrides::default()).unwrap();
    let mut input: serde_json::Value =
        serde_json::from_slice(&original.to_json().unwrap()).unwrap();
    input["labels"] = serde_json::json!({"operator": ["one", "two"]});
    let input_bytes = input.to_string();
    let replacement = NodeKey::select(None).unwrap();
    let secret = Zeroizing::new(hex::encode(replacement.secret.as_slice()));
    let overrides = WalletOverrides {
        node: Some(&secret),
        vrf: None,
    };
    let updated = Wallet::parse(input_bytes.as_bytes(), 0, overrides).unwrap();
    let bytes = updated.updated_json(input_bytes.as_bytes()).unwrap();
    let reloaded = Wallet::parse(&bytes, 0, WalletOverrides::default()).unwrap();
    assert_eq!(reloaded.identity.address, replacement.address);
    assert_eq!(
        reloaded.identity.vrf_public_key,
        original.identity.vrf_public_key
    );
    let output: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(output["labels"], input["labels"]);
}
