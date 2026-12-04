//! Checks the selected chain against stored primary and concrete state.

use super::*;

pub(super) fn exact_status(storage: &Storage, field: StatusField, expected: u64) -> Result<()> {
    let raw = storage
        .get_raw(Column::Status, &[field as u8])?
        .context("PRODUCTION_REQUIRED_STATUS_MISSING")?;
    ensure!(
        raw.as_slice() == expected.to_le_bytes(),
        "PRODUCTION_STATUS_MISMATCH"
    );
    Ok(())
}

pub(in crate::consensus_application) fn read_committed_identity(
    storage: &Storage,
) -> Result<ConcreteStateIdentity> {
    let raw = storage
        .final_chain()
        .meta_value(FinalChain::DB_META_LAST_NUMBER)?
        .context("PRODUCTION_FINAL_CHAIN_HEAD_MISSING")?;
    let bytes: [u8; 8] = raw
        .as_slice()
        .try_into()
        .map_err(|_| anyhow::anyhow!("PRODUCTION_FINAL_CHAIN_HEAD_ENCODING"))?;
    let period = FinalChainBlockNumber::new(u64::from_le_bytes(bytes));
    read_header_identity(storage, period)
}

fn read_header_identity(
    storage: &Storage,
    period: FinalChainBlockNumber,
) -> Result<ConcreteStateIdentity> {
    let raw = storage
        .final_chain()
        .block_header_raw(period.as_u64())?
        .with_context(|| {
            format!(
                "PRODUCTION_FINAL_CHAIN_HEADER_MISSING: period {}",
                period.as_u64()
            )
        })?;
    let header = StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&raw))?;
    Ok(ConcreteStateIdentity {
        period,
        state_root: header.state_root.0,
    })
}

pub(super) fn check_execution_heads(
    storage: &Storage,
    primary: ConcreteStateIdentity,
    concrete: ConcreteStateIdentity,
    pbft_period: u64,
) -> Result<()> {
    let primary_period = primary.period.as_u64();
    let concrete_period = concrete.period.as_u64();
    if primary == concrete && pbft_period == concrete_period {
        return Ok(());
    }
    let reason = match primary_period.cmp(&concrete_period) {
        std::cmp::Ordering::Greater if pbft_period >= primary_period => {
            let base = read_header_identity(storage, concrete.period).with_context(|| format!(
                "PRODUCTION_RECOVERY_INPUT_REQUIRED: cannot verify the retained base header. primary={primary_period} concrete={concrete_period} pbft={pbft_period}"
            ))?;
            if base == concrete {
                "Primary execution is ahead of the concrete commit. Validate and replay retained periods from the concrete head or restore matching checkpoints"
            } else {
                "The primary header at the concrete period has a different state root. Restore matching checkpoints"
            }
        }
        std::cmp::Ordering::Greater => {
            "Primary execution is ahead of the concrete and PBFT heads. Restore matching checkpoints"
        }
        std::cmp::Ordering::Less => {
            "The concrete commit is ahead of primary execution. Restore matching checkpoints"
        }
        std::cmp::Ordering::Equal if primary != concrete => {
            "The committed identities differ at the same period. Restore matching checkpoints"
        }
        std::cmp::Ordering::Equal => {
            "The PBFT head differs from the execution head. Check the retained certified periods"
        }
    };
    anyhow::bail!(
        "PRODUCTION_RECOVERY_INPUT_REQUIRED: {reason}. primary={primary_period} concrete={concrete_period} pbft={pbft_period} primary_root={:#x} concrete_root={:#x}",
        H256(primary.state_root),
        H256(concrete.state_root)
    )
}

fn check_primary_heads(
    bootstrap: &ConsensusApplicationBootstrap,
    storage: &Storage,
    committed: ConcreteStateIdentity,
) -> Result<crate::pbft_chain::PbftChainPersistedHeadIdentity> {
    ensure!(
        bootstrap.schema_major != 0,
        "CONSENSUS_APPLICATION_SCHEMA_MAJOR_ZERO"
    );
    exact_status(
        storage,
        StatusField::DbMajorVersion,
        u64::from(bootstrap.schema_major),
    )?;
    exact_status(
        storage,
        StatusField::DbMinorVersion,
        u64::from(bootstrap.schema_minor),
    )?;
    bootstrap::concrete_root_policy_present(storage).context("PRODUCTION_STATUS_MISMATCH")?;
    ensure!(
        storage.metadata().genesis_hash()?.as_deref()
            == Some(bootstrap.storage_genesis_hash.as_bytes()),
        "PRODUCTION_GENESIS_MISMATCH"
    );
    let primary = read_committed_identity(storage)?;
    let head = load_persisted_pbft_chain_head_identity(storage)?
        .context("PRODUCTION_PBFT_HEAD_MISSING")?;
    check_execution_heads(storage, primary, committed, head.size)?;
    if head.size != 0 {
        ensure!(
            storage.period().by_pbft_hash(head.last_pbft_block_hash)? == Some(head.size),
            "PRODUCTION_PBFT_PERIOD_MAPPING_MISMATCH"
        );
        ensure!(
            crate::pbft_chain::load_pbft_block_from_storage(storage, head.last_pbft_block_hash)?
                .found,
            "PRODUCTION_PBFT_BLOCK_MISSING"
        );
    }
    Ok(head)
}

fn pairing_bytes(
    bootstrap: &ConsensusApplicationBootstrap,
    concrete: &ConcreteLifecycleObservation,
) -> Result<Vec<u8>> {
    let expected_chain = concrete_chain_config_identity(bootstrap.storage_genesis_hash);
    ensure!(
        concrete.identity.policy_version == FINAL_CHAIN_CONCRETE_ROOT_POLICY_V1
            && concrete.identity.database_id != [0; 32]
            && concrete.identity.chain_id == expected_chain,
        "PRODUCTION_CONCRETE_IDENTITY_MISMATCH"
    );
    let mut canonical = RlpStream::new_list(4);
    canonical
        .append(&1_u64)
        .append(&bootstrap.storage_genesis_hash.as_bytes())
        .append(&concrete.identity.database_id.as_slice())
        .append(&concrete.identity.chain_id.as_slice());
    Ok(canonical.out().to_vec())
}

fn check_no_pending_publication(
    storage: &Storage,
    concrete: &ConcreteLifecycleObservation,
) -> Result<()> {
    ensure!(
        concrete.pending_marker_rlp.is_empty()
            && storage
                .final_chain()
                .external_evm_pending_publication_raw()?
                .is_none()
            && storage
                .get_raw(Column::Status, PBFT_CERTIFIED_INTENT_KEY)?
                .is_none(),
        "PRODUCTION_RECOVERY_INPUT_REQUIRED: pending publication"
    );
    ensure!(
        storage.metadata().pbft_execution_schedule_raw()?.is_none(),
        "PRODUCTION_SCHEDULE_APPROVAL_UNAVAILABLE"
    );
    Ok(())
}

pub(super) fn check_existing_sources(
    bootstrap: &ConsensusApplicationBootstrap,
    storage: &Storage,
    concrete: &ConcreteLifecycleObservation,
) -> Result<H256> {
    let head = check_primary_heads(bootstrap, storage, concrete.committed)?;
    let pairing = storage
        .final_chain()
        .concrete_state_pairing_raw()?
        .context("PRODUCTION_CONCRETE_PAIRING_MISSING")?;
    ensure!(
        pairing == pairing_bytes(bootstrap, concrete)?,
        "PRODUCTION_CONCRETE_PAIRING_MISMATCH"
    );
    check_no_pending_publication(storage, concrete)?;
    let restored = restore_pbft_chain_from_storage(storage)?;
    ensure!(
        !restored.initialized_default
            && restored.head.size == head.size
            && restored.head.last_pbft_block_hash == head.last_pbft_block_hash,
        "PRODUCTION_PBFT_HEAD_CHANGED"
    );
    let genesis = storage
        .final_chain()
        .block_header_raw(0)?
        .context("PRODUCTION_GENESIS_HEADER_MISSING")?;
    if concrete.imported_anchor.is_none() {
        for period in [0, concrete.committed.period.as_u64()] {
            BoundConsensusApplication::check_native_execution_state(storage, period)?;
        }
    }
    Ok(StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&genesis))?.state_root)
}

impl BoundConsensusApplication {
    /// Records a pairing only at the initial imported checkpoint. Once installed,
    /// the existing pairing must refer to the same concrete database and chain.
    pub fn enroll_imported_pair(
        bootstrap: &ConsensusApplicationBootstrap,
        storage: &Storage,
        lifecycle: &rustaxa_storage::ConcreteStateLifecycle,
    ) -> Result<()> {
        let _operation = storage.mutation_coordinator().begin_mutation()?;
        let concrete = lifecycle.observation()?;
        let anchor = concrete
            .imported_anchor
            .context("PRODUCTION_IMPORT_ANCHOR_MISSING")?;
        let expected = pairing_bytes(bootstrap, &concrete)?;
        if let Some(existing) = storage.final_chain().concrete_state_pairing_raw()? {
            ensure!(existing == expected, "PRODUCTION_CONCRETE_PAIRING_MISMATCH");
            return Ok(());
        }
        ensure!(
            concrete.generation == 0 && concrete.committed == anchor,
            "PRODUCTION_IMPORT_ANCHOR_MISMATCH"
        );
        check_primary_heads(bootstrap, storage, anchor)?;
        check_no_pending_publication(storage, &concrete)?;
        ensure!(
            storage
                .get_raw(Column::Status, certified_publication::RULE_KEY)?
                .is_none(),
            "PRODUCTION_IMPORT_EXISTING_PUBLICATION_RULE"
        );
        storage
            .final_chain()
            .write_concrete_state_pairing(&expected)
    }

    /// Checks the persisted inputs used by the materialized native execution backend.
    pub fn check_native_execution_state(storage: &Storage, period: u64) -> Result<()> {
        ensure!(
            storage.final_chain().dpos_snapshot_raw(period)?.is_some()
                && storage
                    .final_chain()
                    .account_snapshot_raw(period)?
                    .is_some(),
            "PRODUCTION_NATIVE_SNAPSHOT_MISSING: period {period}"
        );
        Ok(())
    }

    /// Checks an existing primary against the selected chain and concrete descriptor.
    /// All reads use existing rows, including the persisted PBFT head.
    #[doc(hidden)]
    pub fn check_legacy_primary(
        bootstrap: &ConsensusApplicationBootstrap,
        storage: &Storage,
        committed: ConcreteStateIdentity,
    ) -> Result<()> {
        check_primary_heads(bootstrap, storage, committed)?;
        Ok(())
    }
}
