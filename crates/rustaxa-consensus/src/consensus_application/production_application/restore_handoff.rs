//! Validate the canonical FinalChain and PBFT ancestry before replacing local execution metadata.
use super::*;
use rustaxa_types::codec::rlp::final_chain::{LegacyBlockHeaderRlp, LegacyBlockHeaderRlpInput};
use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
use rustaxa_types::pbft::PbftBlockLink;

impl BoundConsensusApplication {
    /// Checks the canonical head and any retained header at the prior concrete checkpoint.
    /// An unfinished publication retains its original database identity and recovery inputs.
    pub fn check_taraxa_handoff(
        bootstrap: &ConsensusApplicationBootstrap,
        storage: &Storage,
        committed: ConcreteStateIdentity,
        previous: Option<ConcreteStateIdentity>,
    ) -> Result<()> {
        let head = super::restore_sources::check_primary_heads(bootstrap, storage, committed)?;
        ensure!(
            storage
                .final_chain()
                .external_evm_pending_publication_raw()?
                .is_none()
                && storage.pending_certified_intent()?.is_none(),
            "PRODUCTION_RECOVERY_INPUT_REQUIRED: pending publication"
        );
        let base = previous.unwrap_or(committed);
        ensure!(
            base.period <= committed.period,
            "Concrete handoff would rewind the chain"
        );
        verify_handoff_header(bootstrap, storage, committed, head.last_pbft_block_hash)?;
        if base != committed {
            check_prior_header(storage, base)?;
        }
        Ok(())
    }

    /// Reuses a compatible local database identifier when rebuilding optional concrete metadata.
    pub fn paired_database_id(
        bootstrap: &ConsensusApplicationBootstrap,
        storage: &Storage,
    ) -> Result<Option<[u8; 32]>> {
        let Some(raw) = storage.final_chain().concrete_state_pairing_raw()? else {
            return Ok(None);
        };
        let rlp = Rlp::new(&raw);
        let id = (|| -> Option<[u8; 32]> {
            let id = rlp.val_at::<H256>(2).ok()?.0;
            (rlp.item_count().ok()? == 4
                && rlp.val_at::<u64>(0).ok()? == 1
                && rlp.val_at::<H256>(1).ok()? == bootstrap.storage_genesis_hash
                && rlp.val_at::<H256>(3).ok()?.0
                    == concrete_chain_config_identity(bootstrap.storage_genesis_hash)
                && id != [0; 32])
                .then_some(id)
        })();
        Ok(id)
    }

    pub fn has_materialized_execution_state(storage: &Storage, period: u64) -> Result<bool> {
        Ok(storage.final_chain().dpos_snapshot_raw(period)?.is_some()
            && storage
                .final_chain()
                .account_snapshot_raw(period)?
                .is_some())
    }
}

pub(super) fn check_prior_header(storage: &Storage, base: ConcreteStateIdentity) -> Result<()> {
    // Upstream lite pruning can remove old headers while retaining a newer canonical head.
    let height = base.period.as_u64();
    if let Some(raw) = storage.final_chain().block_header_raw(height)? {
        let record = StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&raw))?;
        ensure!(
            record.state_root.0 == base.state_root,
            "Handoff base state root mismatch at {height}"
        );
    }
    if let Some(hash) = storage.final_chain().block_hash_by_number(height)? {
        let bytes: [u8; 32] = hash
            .try_into()
            .map_err(|_| anyhow::anyhow!("Invalid prior FinalChain hash at {height}"))?;
        if let Some(index) = storage.final_chain().block_number_by_hash(H256(bytes))? {
            ensure!(
                index == height.to_le_bytes(),
                "Invalid prior FinalChain hash index at {height}"
            );
        }
    }
    Ok(())
}

fn verify_handoff_header(
    bootstrap: &ConsensusApplicationBootstrap,
    storage: &Storage,
    identity: ConcreteStateIdentity,
    expected_pbft: H256,
) -> Result<()> {
    let height = identity.period.as_u64();
    let raw = storage
        .final_chain()
        .block_header_raw(height)?
        .with_context(|| format!("Missing handoff FinalChain header at {height}"))?;
    let record = StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&raw))?;
    ensure!(
        record.state_root.0 == identity.state_root,
        "Handoff base state root mismatch at {height}"
    );
    let mut header = LegacyBlockHeaderRlpInput::new(
        StoredBlockHeaderRlp::new(&raw),
        bootstrap.final_chain.block_gas_limit.as_u64(),
        bootstrap.final_chain.genesis_timestamp,
    )
    .block_number(identity.period);
    let pbft;
    if height != 0 {
        pbft = crate::pbft_chain::load_pbft_block_from_storage(storage, expected_pbft)?;
        ensure!(pbft.found, "Missing handoff PBFT block at {height}");
        let block = SignedPbftBlockRlp::new(&pbft.block_rlp);
        let link = PbftBlockLink::try_from(block)?;
        ensure!(
            link.period == height,
            "Invalid handoff PBFT period at {height}"
        );
        if let Some(parent_height) = storage.period().by_pbft_hash(link.prev_block_hash)? {
            ensure!(
                parent_height == height - 1,
                "Invalid handoff PBFT parent at {height}"
            );
        }
        if let Some(parent_hash) = storage.final_chain().block_hash_by_number(height - 1)? {
            ensure!(
                parent_hash == record.parent_hash.as_bytes(),
                "Invalid handoff FinalChain parent at {height}"
            );
        }
        header = header.signed_pbft_block(block);
    } else {
        ensure!(
            expected_pbft.is_zero(),
            "Invalid handoff PBFT genesis parent"
        );
    }
    let hash = LegacyBlockHeaderRlp::try_from(header)?.hash()?;
    ensure!(
        storage
            .final_chain()
            .block_hash_by_number(height)?
            .as_deref()
            == Some(hash.as_bytes())
            && storage.final_chain().block_number_by_hash(hash)?.as_deref()
                == Some(&height.to_le_bytes()),
        "Invalid handoff FinalChain hash at {height}"
    );
    Ok(())
}
