//! Captures and saves bounded database images for publication tests.

use anyhow::{Context, Result, ensure};
use rustaxa_consensus::ConsensusApplicationBootstrap;
use rustaxa_storage::integration_inspection::DatabaseImage;
use rustaxa_storage::{ConcreteStateLifecycle, Config, Storage};
use tiny_keccak::{Hasher, Keccak};

use super::ProductionApplication;

pub(super) fn images(
    application: &ProductionApplication,
) -> Result<(DatabaseImage, DatabaseImage)> {
    application
        .inner
        .application
        .integration_transition_database_images()
}

pub(in crate::production_owner) fn save_image(
    image: &DatabaseImage,
    path: &std::path::Path,
) -> Result<()> {
    let bytes = image
        .columns
        .iter()
        .try_fold(0_usize, |sum, (name, rows)| {
            rows.iter().try_fold(sum + name.len() + 128, |sum, (k, v)| {
                sum.checked_add(k.len() + v.len() + 64)
            })
        })
        .context("PUBLICATION_TEST_IMAGE_SIZE_OVERFLOW")?;
    let bytes = image
        .wal_files
        .iter()
        .try_fold(bytes, |sum, (name, value)| {
            sum.checked_add(name.len() + value.len() + 64)
        })
        .context("PUBLICATION_TEST_IMAGE_SIZE_OVERFLOW")?;
    ensure!(
        bytes <= 8 * 1024 * 1024,
        "PUBLICATION_TEST_IMAGE_RETENTION_BOUND"
    );
    image.save(path)
}

pub(super) fn raw_images(
    config: &ConsensusApplicationBootstrap,
) -> Result<(DatabaseImage, DatabaseImage)> {
    let storage = Storage::open_existing(Config::new(config.storage_path.clone()))?;
    let mut hash = Keccak::v256();
    let mut chain = [0; 32];
    hash.update(b"rustaxa-final-chain-concrete-chain-identity-v1");
    hash.update(config.storage_genesis_hash.as_bytes());
    hash.finalize(&mut chain);
    let path = config.storage_path.join("state_db");
    let observed = ConcreteStateLifecycle::inspect_existing(&path, chain)?;
    let concrete = ConcreteStateLifecycle::open(&path, chain, observed.committed)?;
    Ok((
        storage.integration_database_image()?,
        concrete.integration_database_image()?,
    ))
}
