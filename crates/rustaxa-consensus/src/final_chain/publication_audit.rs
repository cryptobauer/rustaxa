//! Audits external EVM publication and its persisted snapshot status.

use super::*;

impl FinalChain {
    /// Audits an external-EVM publication plan against persisted FinalChain rows.
    ///
    /// This read-only parity helper is intended for tests and smoke validation
    /// after live publication or restart recovery. It recomputes the plan id
    /// and verifies that the Rust-owned publication batch wrote exactly the
    /// storage rows described by the plan: stored header, hash indexes,
    /// receipt-by-period, transaction locations, receipt-by-transaction hash,
    /// bloom index leaf, period system transaction hashes, DPoS/account
    /// snapshot publication state, and pending marker clearance. It does not
    /// execute EVM, mutate storage, or rely on C++ FinalChain materialization.
    pub fn audit_external_evm_publication(
        &self,
        plan: FinalChainExternalEvmPublicationPlan,
    ) -> Result<FinalChainExternalEvmPublicationAuditReport, anyhow::Error> {
        self.audit_external_evm_publication_inner(plan, None)
    }

    /// Audits an external-EVM publication plan against persisted FinalChain rows
    /// and the committed external StateAPI descriptor.
    ///
    /// This is the execution-facade audit used at the external EVM boundary. It
    /// performs every storage check from [`Self::audit_external_evm_publication`]
    /// and also verifies that the external committed period matches the
    /// publication period and the committed root matches the published block
    /// header state root.
    pub fn audit_external_evm_publication_with_committed_state(
        &self,
        plan: FinalChainExternalEvmPublicationPlan,
        committed_state: FinalChainExternalEvmCommittedStateDescriptor,
    ) -> Result<FinalChainExternalEvmPublicationAuditReport, anyhow::Error> {
        self.audit_external_evm_publication_inner(plan, Some(committed_state))
    }

    pub(super) fn audit_external_evm_publication_inner(
        &self,
        plan: FinalChainExternalEvmPublicationPlan,
        committed_state: Option<FinalChainExternalEvmCommittedStateDescriptor>,
    ) -> Result<FinalChainExternalEvmPublicationAuditReport, anyhow::Error> {
        let mut checked_fields = 0u64;

        macro_rules! ensure_audit {
            ($condition:expr, $error_code:expr $(,)?) => {{
                checked_fields += 1;
                if !$condition {
                    return Ok(external_evm_publication_audit_report(
                        &plan,
                        checked_fields,
                        FINAL_CHAIN_EVM_PUBLICATION_AUDIT_STATUS_MISMATCH,
                        $error_code,
                    ));
                }
            }};
        }

        ensure_audit!(
            plan.error_code.is_empty(),
            format!(
                "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_PLAN_REJECTED: {}",
                plan.error_code
            )
        );
        ensure_audit!(
            plan.plan_id == final_chain_external_evm_publication_plan_id(&plan),
            "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_PLAN_ID_MISMATCH",
        );
        if let Some(committed_state) = committed_state {
            ensure_audit!(
                committed_state.period == plan.period,
                "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_STATE_PERIOD_MISMATCH",
            );
            let planned_header = StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(
                plan.stored_header_rlp.as_slice(),
            ))?;
            ensure_audit!(
                H256::from(committed_state.state_root) == planned_header.state_root,
                "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_STATE_ROOT_MISMATCH",
            );
        }
        ensure_audit!(
            self.last_block_number_typed()? >= plan.period,
            "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_HEAD_BEFORE_PERIOD",
        );
        ensure_audit!(
            self.storage
                .final_chain()
                .block_header_raw(plan.period.as_u64())?
                .as_deref()
                == Some(plan.stored_header_rlp.as_slice()),
            "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_STORED_HEADER_MISMATCH",
        );
        ensure_audit!(
            self.block_hash(plan.period)?.as_deref() == Some(plan.block_hash.as_slice()),
            "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_BLOCK_HASH_INDEX_MISMATCH",
        );
        ensure_audit!(
            self.block_number(plan.block_hash)? == Some(plan.period.as_u64()),
            "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_BLOCK_NUMBER_INDEX_MISMATCH",
        );
        ensure_audit!(
            self.storage.period().receipt(plan.period.as_u64())? == plan.receipts_rlp,
            "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_PERIOD_RECEIPTS_MISMATCH",
        );
        ensure_audit!(
            self.storage
                .transaction()
                .period_system_hashes_rlp(plan.period.as_u64())?
                == plan.system_transaction_hashes_rlp,
            "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_SYSTEM_TRANSACTION_HASHES_MISMATCH",
        );
        let dpos_snapshot_raw = self
            .storage
            .final_chain()
            .dpos_snapshot_raw(plan.period.as_u64())?;
        ensure_audit!(
            dpos_snapshot_raw.is_some(),
            "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_DPOS_SNAPSHOT_MISSING",
        );
        if let Some(snapshot_raw) = dpos_snapshot_raw.as_deref() {
            ensure_audit!(
                decode_dpos_snapshot_rlp(snapshot_raw).is_ok(),
                "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_DPOS_SNAPSHOT_INVALID",
            );
        }
        ensure_audit!(
            self.storage
                .final_chain()
                .account_snapshot_raw(plan.period.as_u64())?
                .is_none(),
            "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_ACCOUNT_SNAPSHOT_UNEXPECTED",
        );
        if plan.proposal_period_dag_level_update.has_update {
            ensure_audit!(
                self.storage
                    .dag()
                    .proposal_period_at_level(plan.proposal_period_dag_level_update.level)?
                    == Some(plan.period.as_u64()),
                "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_PROPOSAL_PERIOD_MAPPING_MISMATCH",
            );
        }
        ensure_audit!(
            self.verify_external_evm_rewards_stats_update(&plan.rewards_stats_update)?,
            "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_REWARDS_STATS_MISMATCH",
        );
        ensure_audit!(
            self.storage
                .final_chain()
                .external_evm_pending_publication_raw()?
                .is_none(),
            "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_PENDING_MARKER_STILL_PRESENT",
        );
        let chunk_index = plan.period.as_u64() / FINAL_CHAIN_BLOOM_INDEX_SIZE as u64;
        let chunk_slot = (plan.period.as_u64() % FINAL_CHAIN_BLOOM_INDEX_SIZE as u64) as usize;
        let chunk_id = final_chain_log_bloom_chunk_id(0, chunk_index)?;
        let raw_chunk = self.storage.final_chain().log_blooms_chunk_raw(chunk_id)?;
        let chunk = decode_final_chain_log_bloom_chunk(raw_chunk.as_deref())?;
        ensure_audit!(
            chunk[chunk_slot] == plan.indexed_log_bloom,
            "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_BLOOM_INDEX_MISMATCH",
        );

        for publication in &plan.transaction_publications {
            let expected_location = external_evm_transaction_location_rlp(
                plan.period,
                publication.position,
                publication.is_system,
            );
            ensure_audit!(
                self.transaction_location(publication.transaction_hash)?
                    .as_deref()
                    == Some(expected_location.as_slice()),
                "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_TRANSACTION_LOCATION_MISMATCH",
            );
            ensure_audit!(
                self.storage
                    .final_chain()
                    .receipt_by_trx_hash(H256::from(publication.transaction_hash))?
                    .as_deref()
                    == Some(publication.receipt_rlp.as_slice()),
                "FINAL_CHAIN_EVM_PUBLICATION_AUDIT_TRANSACTION_RECEIPT_MISMATCH",
            );
        }

        Ok(external_evm_publication_audit_report(
            &plan,
            checked_fields,
            FINAL_CHAIN_EVM_PUBLICATION_AUDIT_STATUS_MATCHED,
            String::new(),
        ))
    }
}
