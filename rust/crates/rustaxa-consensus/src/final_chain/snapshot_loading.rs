//! Loads persisted DPoS and account snapshots with restart checks.

use super::*;

impl FinalChain {
    /// Loads Rust-persisted historical DPoS snapshots for finalized blocks.
    ///
    /// Missing snapshot payloads are left absent so pre-existing databases do
    /// not silently answer historical DPoS queries from genesis state. Corrupt
    /// persisted snapshot payloads are hard errors because they would make
    /// PBFT/pillar DPoS reads nondeterministic.
    pub(super) fn load_persisted_dpos_snapshots(&self) -> Result<(), anyhow::Error> {
        let last_block = self.last_block_number_typed()?;
        if let Some(raw) = self.storage.final_chain().dpos_snapshot_raw(0)? {
            let snapshot = decode_dpos_snapshot_rlp(&raw)?;
            self.validate_aspen_supply_state(
                FinalChainBlockNumber::GENESIS,
                &snapshot.aspen_supply_state,
            )?;
            let mut snapshots = self
                .dpos_snapshots
                .lock()
                .map_err(|_| anyhow::anyhow!("genesis DPoS snapshot lock poisoned"))?;
            let mut expected = snapshots
                .get(&FinalChainBlockNumber::GENESIS)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("genesis DPoS snapshot missing"))?;
            // The persisted authority is never reconstructed from configuration.
            // All scalar/principal/reward/queue identities must still be this
            // owner's genesis; existing explicit counts cannot be repaired.
            expected.validator_row_authority = snapshot.validator_row_authority.clone();
            anyhow::ensure!(
                expected == snapshot,
                "FINAL_CHAIN_GENESIS_SNAPSHOT_IDENTITY_CONFLICT"
            );
            if let Some(raw) = self.storage.final_chain().account_snapshot_raw(0)? {
                let accounts = decode_account_snapshot_rlp(&raw)?;
                let expected = self
                    .account_snapshots
                    .lock()
                    .map_err(|_| anyhow::anyhow!("genesis account snapshot lock poisoned"))?;
                anyhow::ensure!(
                    expected.get(&FinalChainBlockNumber::GENESIS) == Some(&accounts),
                    "FINAL_CHAIN_GENESIS_ACCOUNT_IDENTITY_CONFLICT"
                );
            }
            snapshots.insert(FinalChainBlockNumber::GENESIS, snapshot);
        }
        if last_block.is_genesis() {
            return Ok(());
        }

        let mut loaded = Vec::new();
        let mut previous_supply_state: Option<AspenSupplyState> = None;
        for (block_number, raw_snapshot) in self
            .storage
            .final_chain()
            .retained_dpos_snapshots_through(last_block.as_u64())?
        {
            let block_number = FinalChainBlockNumber::new(block_number);
            let snapshot = decode_dpos_snapshot_rlp(&raw_snapshot)?;
            self.validate_aspen_supply_state(block_number, &snapshot.aspen_supply_state)?;
            if let Some(previous) = previous_supply_state.as_ref() {
                validate_aspen_supply_history(previous, &snapshot.aspen_supply_state)?;
            }
            previous_supply_state = Some(snapshot.aspen_supply_state.clone());
            loaded.push((block_number, snapshot));
        }
        let mut snapshots = self
            .dpos_snapshots
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain DPoS snapshot lock poisoned"))?;
        snapshots.extend(loaded);
        Ok(())
    }

    /// Validates block-aware Aspen lifecycle invariants before snapshot publication.
    ///
    /// Unmigrated state remains valid after activation because legacy migration
    /// is lazy and external-EVM publication carries the preceding Rust snapshot.
    /// Migrated state before an enabled part-two boundary is impossible, and a
    /// persisted supply above the configured cap is always corrupt.
    pub(super) fn validate_aspen_supply_state(
        &self,
        block_number: FinalChainBlockNumber,
        state: &AspenSupplyState,
    ) -> Result<(), anyhow::Error> {
        let AspenSupplyState::Migrated { total_supply, .. } = state else {
            return Ok(());
        };
        anyhow::ensure!(
            self.aspen_part_two_active(block_number),
            "FINAL_CHAIN_DPOS_ASPEN_MIGRATED_BEFORE_ACTIVATION"
        );
        anyhow::ensure!(
            total_supply.as_u256() <= self.rewards_config.aspen_max_supply.as_u256(),
            "FINAL_CHAIN_DPOS_ASPEN_TOTAL_SUPPLY_EXCEEDS_MAXIMUM"
        );
        Ok(())
    }

    /// Loads Rust-persisted historical account snapshots for finalized blocks.
    ///
    /// Missing non-genesis payloads are left absent so older databases do not
    /// fabricate account facts from genesis. Latest account reads then fail
    /// explicitly until the finalized head has a Rust account snapshot. Corrupt
    /// payloads are hard errors because account facts drive transaction purge,
    /// proposal filtering, and read-only call validation.
    pub(super) fn load_persisted_account_snapshots(&self) -> Result<(), anyhow::Error> {
        let last_block = self.last_block_number_typed()?;
        if last_block.is_genesis() {
            return Ok(());
        }

        let mut loaded_latest = FinalChainBlockNumber::GENESIS;
        let mut loaded_accounts = None;
        let mut snapshots = self
            .account_snapshots
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain account snapshot lock poisoned"))?;
        for (block_number, raw_snapshot) in self
            .storage
            .final_chain()
            .retained_account_snapshots_through(last_block.as_u64())?
        {
            let snapshot = decode_account_snapshot_rlp(&raw_snapshot).map_err(|err| {
                anyhow::anyhow!(
                    "failed to decode persisted account snapshot for block {block_number}: {err}"
                )
            })?;
            let block_number = FinalChainBlockNumber::new(block_number);
            if block_number > loaded_latest {
                loaded_latest = block_number;
                loaded_accounts = Some(snapshot.clone());
            }
            snapshots.insert(block_number, snapshot);
        }
        drop(snapshots);

        if let Some(accounts) = loaded_accounts {
            *self
                .accounts
                .lock()
                .map_err(|_| anyhow::anyhow!("final-chain account lock poisoned"))? = accounts;
            *self.latest_account_snapshot_block.lock().map_err(|_| {
                anyhow::anyhow!("final-chain latest account snapshot lock poisoned")
            })? = loaded_latest;
        }
        Ok(())
    }

    pub(super) fn insert_dpos_snapshot(
        &self,
        block_number: FinalChainBlockNumber,
        snapshot: DposSnapshot,
    ) -> Result<(), anyhow::Error> {
        let mut snapshots = self
            .dpos_snapshots
            .lock()
            .map_err(|_| anyhow::anyhow!("final-chain DPoS snapshot lock poisoned"))?;
        snapshots.insert(block_number, snapshot);
        Ok(())
    }
}
