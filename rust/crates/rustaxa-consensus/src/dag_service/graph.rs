//! Restores the graph and applies add-block and finalization plans under the DAG owner.

use super::*;

impl DagServiceState {
    pub(super) fn restore(
        storage: Arc<Storage>,
        config: DagServiceConfig,
        persist_mapping: bool,
    ) -> Result<Self> {
        let mut state = Self {
            state: DagManagerState::new(config.genesis_hash, config.dag_expiry_limit)?,
            storage,
            next_proposer_session_id: 1,
            next_verify_block_session_id: 1,
            next_add_block_session_id: 1,
            proposer_sessions: BTreeMap::new(),
            proposer_retry_states: BTreeMap::new(),
            verify_block_session: None,
            pending_add_block: None,
        };
        state.restore_graph()?;
        if persist_mapping {
            ensure_proposal_period_mapping(
                state.storage.as_ref(),
                config.max_levels_per_period,
                0,
            )?;
        }
        Ok(state)
    }

    /// Validates and publishes proposal-period mapping status from storage.
    pub fn complete_restore_mapping(&self, max_levels_per_period: u64) -> Result<bool> {
        ensure_proposal_period_mapping(self.storage.as_ref(), max_levels_per_period, 0)
    }

    fn restore_graph(&mut self) -> Result<()> {
        let pbft_restore = restore_pbft_chain_from_storage(self.storage.as_ref())
            .context("DAG_RUNTIME_RESTORE_PBFT_HEAD")?;
        let stored_anchor = pbft_restore.head.last_non_null_pbft_dag_anchor_hash;
        let anchor = if stored_anchor == H256::zero() {
            self.state.anchor()
        } else {
            stored_anchor
        };
        let anchor_level = if stored_anchor == H256::zero() {
            0
        } else {
            self.storage
                .dag()
                .by_hash(anchor)
                .with_context(|| format!("DAG_RUNTIME_RESTORE_ANCHOR_BLOCK: {anchor:?}"))?
                .level
        };

        let mut non_finalized_blocks = Vec::new();
        for (_level, blocks) in self
            .storage
            .dag()
            .non_finalized()
            .context("DAG_RUNTIME_RESTORE_NON_FINALIZED_BLOCKS")?
        {
            for block_rlp in blocks {
                non_finalized_blocks.push(
                    dag_manager_block_from_rlp(&block_rlp)
                        .context("DAG_RUNTIME_RESTORE_NON_FINALIZED_BLOCK_DECODE")?,
                );
            }
        }

        let max_level = non_finalized_blocks
            .iter()
            .map(|block| block.level)
            .chain((stored_anchor != H256::zero()).then_some(anchor_level))
            .max()
            .unwrap_or(0);
        let non_finalized_min_difficulty = non_finalized_blocks
            .iter()
            .map(|block| block.difficulty)
            .min()
            .unwrap_or(u32::MAX);
        let dag_expiry_level = max_level.saturating_sub(u64::from(self.state.dag_expiry_limit()));

        self.state
            .rebuild_from_snapshot(DagManagerSnapshot {
                old_anchor: anchor,
                anchor,
                anchor_level,
                period: pbft_restore.head.size,
                max_level,
                dag_expiry_level,
                non_finalized_min_difficulty,
                non_finalized_blocks,
            })
            .context("DAG_RUNTIME_RESTORE_REBUILD")
    }

    /// Plans one add-block transition from live graph and native storage facts.
    pub(crate) fn plan_add_block(
        &self,
        block: &DagManagerBlock,
        save: bool,
        proposed: bool,
    ) -> Result<DagAddBlockEffectPlan> {
        let block_in_state = self.state.has_vertex(block.hash);
        let block_in_storage = dag_block_exists_in_storage(self.storage.as_ref(), block.hash)
            .context("DAG_RUNTIME_ADD_BLOCK_EXISTS")?;
        let block_exists = if save {
            block_in_storage
        } else {
            block_in_state || block_in_storage
        };
        let pivot_tips = if save
            && !block_in_state
            && !block_exists
            && block.level >= self.state.dag_expiry_level()
        {
            let pivot = self.reference_metadata(block.pivot)?;
            let tips = block
                .tips
                .iter()
                .map(|tip| self.reference_metadata(*tip))
                .collect::<Result<Vec<_>>>()?;
            validate_pivot_tips_metadata(block.level, pivot, &tips)
        } else {
            crate::dag::DagPivotTipsValidation {
                ok: true,
                expected_level: block.level,
                level_matches: true,
                missing_references: Vec::new(),
            }
        };
        let mut plan = plan_dag_add_block_effects(DagAddBlockEffectInput {
            save,
            proposed,
            block_exists,
            block_level: block.level,
            dag_expiry_level: self.state.dag_expiry_level(),
            references_available: pivot_tips.ok,
            missing_references: pivot_tips.missing_references,
        });
        if save && block_in_state && !block_in_storage && plan.accepted && !plan.duplicate {
            plan.add_to_graph = false;
            plan.emit_verified = false;
            plan.gossip = false;
        }
        Ok(plan)
    }

    /// Reads canonical persisted DAG counters from the shared storage owner.
    pub(crate) fn persistence_counters(&self) -> Result<DagPersistenceCounters> {
        dag_persistence_counters_from_storage(self.storage.as_ref())
    }

    /// Validates pivot and tip references using live graph state plus storage fallback.
    pub(crate) fn validate_pivot_tips(
        &self,
        block_level: u64,
        pivot: H256,
        tips: &[H256],
    ) -> Result<DagPivotTipsValidation> {
        let pivot = self.reference_metadata(pivot)?;
        let tips = tips
            .iter()
            .map(|tip| self.reference_metadata(*tip))
            .collect::<Result<Vec<_>>>()?;
        Ok(validate_pivot_tips_metadata(block_level, pivot, &tips))
    }

    /// Builds deterministic non-finalized sync payload from live ordering and storage lookups.
    pub(crate) fn non_finalized_sync_payload(
        &self,
        known_hashes: &[H256],
    ) -> Result<DagRuntimeNonFinalizedSyncPayload> {
        let selected_hashes = self
            .state
            .select_non_finalized_hashes_excluding_known(known_hashes);
        let storage = collect_non_finalized_sync_payload_from_storage(
            self.storage.as_ref(),
            &selected_hashes,
        )
        .context("DAG_RUNTIME_SYNC_STORAGE_PAYLOAD")?;
        Ok(DagRuntimeNonFinalizedSyncPayload {
            period: self.state.period(),
            storage,
        })
    }

    /// Resolves a block hash by in-memory membership or persisted storage.
    pub(crate) fn is_block_known(&self, hash: H256) -> Result<bool> {
        Ok(
            self.state.has_vertex(hash)
                || dag_block_exists_in_storage(self.storage.as_ref(), hash)?,
        )
    }

    /// Loads canonical block RLP from persisted storage.
    pub(crate) fn load_block(&self, hash: H256) -> Result<DagBlockStorageLookup> {
        load_dag_block_from_storage(self.storage.as_ref(), hash)
    }

    /// Selects proposer tips from storage-backed frontier hashes and gas policy.
    pub(crate) fn plan_proposer_tip_selection(
        &self,
        input: DagProposerStorageTipSelectionInput,
    ) -> Result<DagProposerTipSelection> {
        plan_dag_proposer_tip_selection_from_storage(self.storage.as_ref(), input)
    }

    /// Applies a finalized order through candidate state and one Rust storage batch.
    ///
    /// The candidate DAG state is published only after all cleanup facts are
    /// preflighted and the durable counter, DAG-row, and transaction-row batch
    /// commits. Empty-anchor periods advance without requiring a stored block.
    pub(crate) fn apply_finalized_order(
        &mut self,
        new_anchor: H256,
        new_period: u64,
        finalized_order: Vec<H256>,
    ) -> Result<DagFinalizationCommit> {
        let anchor_level = if new_anchor.is_zero() {
            None
        } else {
            Some(
                self.storage
                    .dag()
                    .by_hash(new_anchor)
                    .with_context(|| {
                        format!("DAG_RUNTIME_FINALIZATION_ANCHOR_BLOCK: {new_anchor:?}")
                    })?
                    .level,
            )
        };
        let (candidate_state, plan) = self.prepare_finalized_order_state(
            new_anchor,
            new_period,
            &finalized_order,
            anchor_level,
        )?;
        let cleanup = apply_finalization_cleanup_from_storage(
            self.storage.as_ref(),
            &plan.counter_update_hashes,
            &plan.expired_hashes,
            &plan.remaining_hashes,
        )
        .context("DAG_RUNTIME_FINALIZATION_STORAGE_APPLY")?;
        self.state = candidate_state;
        Ok(DagFinalizationCommit {
            finalized_count: plan.finalized_count,
            expired_hashes: cleanup.expired_hashes,
            remove_transaction_hashes: cleanup.remove_transaction_hashes,
        })
    }

    pub(crate) fn prepare_finalized_order_state(
        &self,
        new_anchor: H256,
        new_period: u64,
        finalized_order: &[H256],
        anchor_level: Option<u64>,
    ) -> Result<(DagManagerState, DagManagerFinalizationPlan)> {
        let mut candidate_state = self.state.clone();
        ensure!(
            new_anchor.is_zero() == anchor_level.is_none(),
            "DAG_RUNTIME_FINALIZATION_ANCHOR_MISMATCH"
        );
        let plan = if let Some(anchor_level) = anchor_level {
            candidate_state
                .set_finalized_order(new_anchor, new_period, finalized_order, anchor_level)
                .context("DAG_RUNTIME_SET_FINALIZED_ORDER")?
        } else {
            candidate_state
                .advance_empty_period(new_period)
                .context("DAG_RUNTIME_ADVANCE_EMPTY_PERIOD")?;
            DagManagerFinalizationPlan {
                previous_period: self.state.period(),
                new_period,
                previous_anchor: self.state.anchor(),
                current_anchor: self.state.anchor(),
                finalized_count: 0,
                dag_expiry_level: candidate_state.dag_expiry_level(),
                counter_update_hashes: Vec::new(),
                expired_hashes: Vec::new(),
                remaining_hashes: candidate_state
                    .non_finalized_blocks()
                    .values()
                    .flatten()
                    .copied()
                    .collect(),
            }
        };
        Ok((candidate_state, plan))
    }

    fn reference_metadata(&self, hash: H256) -> Result<DagReferenceMetadata> {
        let metadata = self.state.reference_metadata(hash);
        if metadata.found {
            return Ok(metadata);
        }
        if self
            .storage
            .dag()
            .by_hash_rlp_optional(hash)
            .context("DAG_RUNTIME_REFERENCE_STORAGE_LOOKUP")?
            .is_none()
        {
            return Ok(metadata);
        }
        let block = self
            .storage
            .dag()
            .by_hash(hash)
            .context("DAG_RUNTIME_REFERENCE_STORAGE_DECODE")?;
        Ok(DagReferenceMetadata {
            hash,
            found: true,
            level: block.level,
        })
    }
}
