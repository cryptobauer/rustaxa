//! Persists and installs current block and anchor changes under the service owner.

use super::*;

impl PillarChainState {
    /// Persists and publishes canonical current-pillar data for one generation.
    ///
    /// The current-anchor write lock is retained through persistence so readers
    /// never observe an in-memory anchor whose canonical storage row failed.
    /// Stale generations, malformed/noncanonical RLP, storage failures, and
    /// generation overflow leave the previous snapshot unchanged.
    pub(crate) fn apply_current_block_data(
        &self,
        data_rlp: Vec<u8>,
        expected_anchor_generation: u64,
    ) -> Result<()> {
        self.publish_current_block_data(data_rlp, expected_anchor_generation, false)
    }

    pub(crate) fn install_committed_current_block_data(
        &self,
        data_rlp: Vec<u8>,
        expected_anchor_generation: u64,
    ) -> Result<()> {
        self.publish_current_block_data(data_rlp, expected_anchor_generation, true)
    }

    fn publish_current_block_data(
        &self,
        data_rlp: Vec<u8>,
        expected_anchor_generation: u64,
        already_committed: bool,
    ) -> Result<()> {
        ensure!(
            !data_rlp.is_empty(),
            "PILLAR_CURRENT_BLOCK_DATA_EMPTY_PAYLOAD"
        );
        let decoded = CurrentPillarBlockDataDb::decode_rlp(&data_rlp)
            .context("decode current pillar block data before apply")?;
        ensure!(
            decoded.encode_rlp() == data_rlp,
            "current pillar block data must use canonical RLP"
        );
        let current_block_rlp = decoded.pillar_block.encode_rlp();
        let anchor = PillarCurrentAnchor {
            period: decoded.pillar_block.period,
            hash: decoded.pillar_block.hash(),
        };
        let mut snapshot = self
            .current_anchor
            .write()
            .map_err(|_| anyhow!("current pillar anchor lock poisoned"))?;
        ensure!(
            snapshot.generation == expected_anchor_generation,
            "PILLAR_BLOCK_CREATION_STALE_ANCHOR"
        );
        let generation = snapshot
            .generation
            .checked_add(1)
            .ok_or_else(|| anyhow!("current pillar anchor generation overflow"))?;

        if already_committed {
            ensure!(
                self.storage.pillar().current_data_rlp()?.as_deref() == Some(data_rlp.as_slice()),
                "PRODUCTION_PILLAR_ANCHOR_DURABLE_ROW_MISMATCH"
            );
        } else {
            save_current_pillar_block_data_storage(self.storage.as_ref(), &data_rlp)?;
        }
        *snapshot = PillarChainStateSnapshot {
            anchor: Some(anchor),
            current_data_rlp: data_rlp,
            current_block_rlp,
            latest_finalized_block: snapshot.latest_finalized_block.clone(),
            latest_finalized_block_rlp: snapshot.latest_finalized_block_rlp.clone(),
            generation,
        };
        Ok(())
    }
}

impl PillarChainService {
    /// Applies canonical current-pillar data for an exact sampled generation.
    ///
    /// Live readiness is required. Persistence completes while the snapshot
    /// write lock is held and before publication; stale generations, malformed
    /// or noncanonical RLP, storage failure, and overflow leave the published
    /// snapshot unchanged.
    pub fn apply_planned_current_block_data(
        &self,
        data_rlp: Vec<u8>,
        expected_anchor_generation: u64,
    ) -> Result<()> {
        self.lock(true)?
            .apply_current_block_data(data_rlp, expected_anchor_generation)
    }

    pub(crate) fn install_committed_current_block_data(
        &self,
        data_rlp: Vec<u8>,
        expected_anchor_generation: u64,
    ) -> Result<()> {
        self.lock(true)?
            .install_committed_current_block_data(data_rlp, expected_anchor_generation)
    }

    /// Persists this node's canonical own-vote bytes for restart recovery.
    ///
    /// Live readiness is required. Empty payloads and storage errors are
    /// returned unchanged; admission into the in-memory vote index remains a
    /// separate pillar-vote task.
    pub fn apply_own_vote(&self, vote_rlp: Vec<u8>) -> Result<()> {
        let state = self.lock(true)?;
        save_own_pillar_block_vote_storage(state.storage.as_ref(), &vote_rlp)
    }
}
