//! Reads the shared PBFT chain and records certified block metadata.

use super::*;

impl PbftService {
    /// Resolves a finalized DAG block position through manager-owned storage.
    pub fn dag_block_period(
        &self,
        hash: ethereum_types::H256,
    ) -> Result<DagBlockPeriodStorageLookup> {
        let manager = self.manager_state();
        dag_block_period_from_storage(manager.storage.as_ref(), hash)
    }

    /// Checks finalized PBFT block membership through manager-owned storage.
    ///
    /// This query does not materialize a legacy PBFT block or mutate state.
    pub fn pbft_block_in_db(&self, hash: ethereum_types::H256) -> Result<bool> {
        let manager = self.manager_state();
        pbft_block_exists_in_storage(manager.storage.as_ref(), hash)
    }

    /// Returns an owned snapshot of the native PBFT manager scalar state.
    ///
    /// Snapshot capture occurs under the manager lock and the returned value
    /// remains valid after the serialization domain is released.
    pub fn manager_snapshot(&self) -> PbftManagerRuntimeSnapshot {
        self.manager_state().state.snapshot()
    }

    /// Returns one coherent PBFT application status snapshot.
    ///
    /// All fields are sampled while the manager serialization guard owns
    /// both the scalar runtime and its PBFT-chain/period-queue siblings. The
    /// queue size is widened losslessly for the stable CXX boundary.
    pub fn application_status_snapshot(&self) -> Result<PbftApplicationStatusSnapshot> {
        self.manager_and_application_status_snapshot()
            .map(|(_, status)| status)
    }

    /// Returns the manager runtime and its client-facing live status under one guard.
    pub fn manager_and_application_status_snapshot(
        &self,
    ) -> Result<(PbftManagerRuntimeSnapshot, PbftApplicationStatusSnapshot)> {
        let manager = self.manager_state();
        let runtime = manager.state.snapshot();
        let chain_size = manager.chain.head().size;
        let status = PbftApplicationStatusSnapshot {
            period: runtime.period,
            round: runtime.round,
            step: runtime.step,
            finalized_chain_size: chain_size,
            syncing_period: manager.period_data_queue.syncing_period(chain_size),
            sync_queue_size: u64::try_from(manager.period_data_queue.size())
                .context("PBFT_APPLICATION_STATUS_QUEUE_SIZE_OVERFLOW")?,
        };
        Ok((runtime, status))
    }

    /// Plans the ordered post-reset period-advance effects under the manager lock.
    ///
    /// The plan derives from the last committed native reset provenance and the
    /// supplied PBFT-chain size; it performs no storage or external effects.
    pub fn plan_advance_period_after_reset(
        &self,
        pbft_chain_size: u64,
    ) -> PbftManagerAdvancePeriodPlan {
        self.manager_state()
            .state
            .plan_advance_period_after_reset(pbft_chain_size)
    }

    /// Publishes validated live broadcast counters under the manager lock.
    ///
    /// Zero counters remain rejected by the scalar runtime without mutation.
    /// This operation is process-local and performs no durable write.
    pub fn apply_broadcast_counters(
        &self,
        broadcast_votes_counter: u32,
        rebroadcast_votes_counter: u32,
        broadcast_reward_votes_counter: u32,
        rebroadcast_reward_votes_counter: u32,
    ) -> PbftManagerRuntimeSnapshot {
        self.manager_state()
            .state
            .apply_committed_broadcast_counters(
                broadcast_votes_counter,
                rebroadcast_votes_counter,
                broadcast_reward_votes_counter,
                rebroadcast_reward_votes_counter,
            )
    }

    /// Publishes broadcast counters only for the epoch that selected them.
    ///
    /// A round/period transition while transport is in flight returns `false`
    /// and preserves the new epoch's reset counters.
    pub fn apply_broadcast_counters_if_epoch(
        &self,
        expected_period: u64,
        expected_round: u64,
        broadcast_votes_counter: u32,
        rebroadcast_votes_counter: u32,
        broadcast_reward_votes_counter: u32,
        rebroadcast_reward_votes_counter: u32,
    ) -> bool {
        let mut manager = self.manager_state();
        let snapshot = manager.state.snapshot();
        if snapshot.period != expected_period || snapshot.round != expected_round {
            return false;
        }
        manager.state.apply_committed_broadcast_counters(
            broadcast_votes_counter,
            rebroadcast_votes_counter,
            broadcast_reward_votes_counter,
            rebroadcast_reward_votes_counter,
        );
        true
    }

    /// Loads the persisted cert-voted recovery payload through manager-owned storage.
    ///
    /// Missing data is represented by an empty byte vector. Storage failures
    /// propagate and no live manager state is changed.
    pub fn cert_voted_block_in_round(&self) -> Result<Vec<u8>> {
        Ok(self
            .manager_state()
            .storage
            .pbft()
            .cert_voted_block_in_round_rlp()?
            .unwrap_or_default())
    }

    /// Loads and validates the persisted `[round, signed block]` record.
    pub(crate) fn decoded_cert_voted_block_in_round(
        &self,
    ) -> Result<Option<CertVotedBlockInRound>> {
        let payload = self.cert_voted_block_in_round()?;
        if payload.is_empty() {
            return Ok(None);
        }
        let payload = Rlp::new(&payload);
        ensure!(payload.item_count()? == 2, "PBFT_CERT_VOTED_PAYLOAD_SHAPE");
        let round = payload.val_at(0)?;
        let block_rlp = payload
            .at(1)
            .context("PBFT_CERT_VOTED_BLOCK")?
            .as_raw()
            .to_vec();
        let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&block_rlp))?;
        Ok(Some(CertVotedBlockInRound {
            round,
            block_rlp,
            link,
        }))
    }

    /// Persists a cert-voted recovery payload before publishing its live metadata.
    ///
    /// The storage write and scalar publication share one manager lock epoch;
    /// failures return before the runtime snapshot changes.
    pub fn save_cert_voted_block_in_round(
        &self,
        period: u64,
        round: u32,
        block_hash: ethereum_types::H256,
        block_rlp: &[u8],
    ) -> Result<PbftManagerRuntimeSnapshot> {
        self.require_unguarded_historical_vote(period, block_hash)?;
        let mut manager = self.manager_state();
        save_cert_voted_block_in_round_storage(
            manager.storage.as_ref(),
            u64::from(round),
            block_rlp,
        )?;
        Ok(manager
            .state
            .apply_committed_cert_voted_block(period, u64::from(round), block_hash))
    }

    /// Publishes already-persisted cert-voted metadata under the manager lock.
    ///
    /// This compatibility task performs no storage write and is used only when
    /// a retained executor has already established durable ownership.
    pub fn apply_cert_voted_block_metadata(
        &self,
        period: u64,
        round: u32,
        block_hash: ethereum_types::H256,
    ) -> PbftManagerRuntimeSnapshot {
        self.manager_state().state.apply_committed_cert_voted_block(
            period,
            u64::from(round),
            block_hash,
        )
    }

    /// Returns an owned snapshot of the current native PBFT chain head.
    ///
    /// The snapshot is coherent under the chain sibling's read lock and is
    /// independent of later updates. A poisoned lock follows the chain
    /// service's fatal panic policy.
    pub fn pbft_chain_head(&self) -> PbftChainHead {
        self.chain().head()
    }

    /// Applies one in-memory PBFT head transition and returns the new snapshot.
    ///
    /// `block_hash` is the next finalized PBFT block and `anchor_hash` is its
    /// DAG anchor, where zero denotes a null anchor. The chain sibling owns
    /// checked size arithmetic and locking; overflow returns an error without
    /// partial mutation. Linkage validation is intentionally a separate task,
    /// and this operation performs no storage write because durable publication
    /// is owned by finalization.
    pub fn pbft_chain_update(&self, block_hash: H256, anchor_hash: H256) -> Result<PbftChainHead> {
        self.chain().update(block_hash, anchor_hash)
    }

    /// Checks native storage for one finalized PBFT block hash.
    ///
    /// The query uses the storage handle owned by the chain sibling and does
    /// not mutate its live head. Backend and index errors are propagated.
    pub fn pbft_chain_block_exists(&self, block_hash: H256) -> Result<bool> {
        self.chain().block_exists(block_hash)
    }

    /// Validates whether a candidate period and previous hash extend the live head.
    ///
    /// The chain sibling samples one coherent head under its read lock and
    /// returns a typed valid, period-mismatch, or previous-hash-mismatch result.
    /// Validation is side-effect-free; poisoned locks follow the sibling's
    /// fatal panic policy.
    pub fn pbft_chain_validate_block(&self, period: u64, prev_hash: H256) -> PbftBlockValidation {
        self.chain().validate_block(period, prev_hash)
    }
}
