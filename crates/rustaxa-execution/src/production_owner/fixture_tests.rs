//! Exercises the production owner against disposable stores selected through the Rust CLI.
use super::*;
use rustaxa_config::{SelectedProductionConfig, StartupVersion, resolve_existing_node};
use rustaxa_consensus::production_bootstrap::prepare_disposable_native_fixture;
use std::path::Path;

const SECRET: [u8; 32] = [0x55; 32];

pub(super) fn fixture(
    root: &Path,
    certified: bool,
) -> Result<(SelectedProductionConfig, [u8; 64])> {
    let (selected, vrf) = select_fixture(root, certified, |_| {})?;
    prepare_disposable_native_fixture(&selected)?;
    Ok((selected, vrf))
}

pub(super) fn select_fixture(
    root: &Path,
    certified: bool,
    configure: impl FnOnce(&mut serde_json::Value),
) -> Result<(SelectedProductionConfig, [u8; 64])> {
    let inputs =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/node_configuration");
    let (public, vrf) = rustaxa_vdf::vrf::keypair_from_seed(&[0x42; 32])?;
    let mut genesis: serde_json::Value = serde_json::from_slice(&std::fs::read(
        inputs.join("qualified_devnet_genesis.json"),
    )?)?;
    configure(&mut genesis);
    let validators = genesis["dpos"]["initial_validators"]
        .as_array_mut()
        .unwrap();
    validators[0]["vrf_key"] = format!("0x{}", hex::encode(public)).into();
    if !certified {
        validators.truncate(1);
    }
    std::fs::write(root.join("genesis.json"), serde_json::to_vec(&genesis)?)?;
    let mut arguments = [
        format!(
            "--config={}",
            inputs.join("qualified_devnet.toml").display()
        ),
        format!("--genesis={}", root.join("genesis.json").display()),
        format!("--wallet={}", root.join("wallet.json").display()),
        format!("--data-dir={}", root.join("data").display()),
        format!("--node-secret={}", hex::encode(SECRET)),
        format!("--vrf-secret={}", hex::encode(*vrf)),
    ];
    let mut startup = resolve_existing_node(
        &mut arguments,
        root.to_str().unwrap(),
        4,
        StartupVersion {
            schema_major: 1,
            schema_minor: 2,
            major: 1,
            minor: 14,
            patch: 1,
            network: 6,
        },
    )?
    .unwrap();
    let (selected, _, _) = startup.take_production_startup()?.into_parts();
    Ok((*selected, *vrf))
}

#[test]
fn production_owner_checks_regular_and_certified_execution() -> Result<()> {
    for certified in [false, true] {
        let root = tempfile::tempdir()?;
        let (selected, vrf) = fixture(root.path(), certified)?;
        let selected = Arc::new(selected);
        let application = ProductionApplication::open_existing(
            ProductionBootstrapConfig {
                concrete_path: Path::new(&selected.bootstrap().storage_path).join("state_db"),
                selected: Arc::clone(&selected),
            },
            std::iter::once(vrf.as_slice()),
        )?;
        assert!(application.query_client().execution_metrics().is_none());
        integration_tests::run_native_fixture_checks(&application, &selected, SECRET, vrf)?;
    }
    Ok(())
}

#[test]
fn certified_publication_checks_restart_and_each_interruption() -> Result<()> {
    for stop in 0..=7 {
        let root = tempfile::tempdir()?;
        let (selected, vrf) = fixture(root.path(), true)?;
        let other = tempfile::tempdir()?;
        let foreign = if stop == 0 {
            Some(fixture(other.path(), true)?.0)
        } else {
            None
        };
        publication_tests::run_publication_fixture_checks(selected, foreign, SECRET, vrf, stop)?;
    }
    Ok(())
}
