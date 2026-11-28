//! Publishes the external EVM state and verifies its durable artifacts.

use super::*;

impl FinalChain {
    /// Applies a validated external-EVM FinalChain publication plan.
    ///
    /// Inputs are the non-mutating Rust publication plan and the lifecycle
    /// decision produced after the external executor reports committed staged
    /// state. The method validates request identity, recomputes the plan id,
    /// checks the current FinalChain head, and writes header, receipt,
    /// transaction-location, receipt-by-hash, bloom-index, execution-counter,
    /// period system transaction hash, and `LAST_NUMBER` rows in one Rust-owned
    /// batch. It does not execute EVM, receive `StateAPI` handles, or mutate
    /// external staged state.
    pub fn publish_external_evm_publication(
        &self,
        plan: FinalChainExternalEvmPublicationPlan,
        decision: FinalChainExternalEvmCommitDecision,
    ) -> Result<FinalChainExternalEvmPublicationReport, anyhow::Error> {
        self.publish_external_evm_publication_inner(plan, decision, true)
    }

    pub(super) fn publish_external_evm_publication_inner(
        &self,
        plan: FinalChainExternalEvmPublicationPlan,
        decision: FinalChainExternalEvmCommitDecision,
        clear_pending_publication: bool,
    ) -> Result<FinalChainExternalEvmPublicationReport, anyhow::Error> {
        if !plan.error_code.is_empty() {
            return Ok(rejected_external_evm_publication_report(
                &plan,
                format!(
                    "FINAL_CHAIN_EVM_PUBLICATION_PLAN_REJECTED: {}",
                    plan.error_code
                ),
            ));
        }
        if decision.status != FINAL_CHAIN_EVM_COMMIT_DECISION_READY_TO_PUBLISH {
            return Ok(rejected_external_evm_publication_report(
                &plan,
                "FINAL_CHAIN_EVM_PUBLICATION_DECISION_NOT_READY",
            ));
        }
        if !decision.error_code.is_empty() {
            return Ok(rejected_external_evm_publication_report(
                &plan,
                format!(
                    "FINAL_CHAIN_EVM_PUBLICATION_DECISION_REJECTED: {}",
                    decision.error_code
                ),
            ));
        }
        if decision.request_id != plan.request_id {
            return Ok(rejected_external_evm_publication_report(
                &plan,
                "FINAL_CHAIN_EVM_PUBLICATION_REQUEST_ID_MISMATCH",
            ));
        }
        let recomputed_plan_id = final_chain_external_evm_publication_plan_id(&plan);
        if plan.plan_id != recomputed_plan_id || decision.plan_id != recomputed_plan_id {
            return Ok(rejected_external_evm_publication_report(
                &plan,
                "FINAL_CHAIN_EVM_PUBLICATION_PLAN_ID_MISMATCH",
            ));
        }
        if decision.period != plan.period {
            return Ok(rejected_external_evm_publication_report(
                &plan,
                "FINAL_CHAIN_EVM_PUBLICATION_PERIOD_MISMATCH",
            ));
        }
        if decision.publication_block_hash != plan.block_hash {
            return Ok(rejected_external_evm_publication_report(
                &plan,
                "FINAL_CHAIN_EVM_PUBLICATION_BLOCK_HASH_MISMATCH",
            ));
        }
        let expected_decision_id = final_chain_external_evm_commit_decision_id(
            decision.request_id,
            decision.plan_id,
            decision.period,
            decision.publication_block_hash,
        );
        if decision.decision_id != expected_decision_id {
            return Ok(rejected_external_evm_publication_report(
                &plan,
                "FINAL_CHAIN_EVM_PUBLICATION_DECISION_ID_MISMATCH",
            ));
        }
        let rewards_stats_update =
            match external_evm_rewards_stats_storage_update(&plan.rewards_stats_update) {
                Ok(update) => update,
                Err(error) => {
                    return Ok(rejected_external_evm_publication_report(
                        &plan,
                        format!("FINAL_CHAIN_EVM_PUBLICATION_REWARDS_STATS_INVALID: {error:#}"),
                    ));
                }
            };

        let plan_hash = H256::from(plan.block_hash);
        let indexed_period_for_hash = self.block_number(plan.block_hash)?;
        let current_head = self.last_block_number_typed()?;
        if let Some(existing_hash) = self.block_hash(plan.period)? {
            let existing_hash =
                h256_from_slice(&existing_hash, "external EVM existing block hash")?;
            if existing_hash == plan_hash && indexed_period_for_hash == Some(plan.period.as_u64()) {
                anyhow::ensure!(
                    self.storage
                        .final_chain()
                        .dpos_snapshot_raw(plan.period.as_u64())?
                        .as_deref()
                        == Some(plan.dpos_snapshot_rlp.as_slice()),
                    "FINAL_CHAIN_EVM_PUBLICATION_DPOS_SNAPSHOT_MISMATCH"
                );
                anyhow::ensure!(
                    self.storage
                        .final_chain()
                        .account_snapshot_raw(plan.period.as_u64())?
                        .as_deref()
                        == Some(plan.account_snapshot_rlp.as_slice()),
                    "FINAL_CHAIN_EVM_PUBLICATION_ACCOUNT_SNAPSHOT_MISMATCH"
                );
                if !self.verify_external_evm_rewards_stats_update(&plan.rewards_stats_update)? {
                    return Ok(rejected_external_evm_publication_report(
                        &plan,
                        "FINAL_CHAIN_EVM_PUBLICATION_REWARDS_STATS_MISMATCH",
                    ));
                }
                if plan.period > current_head {
                    return Ok(rejected_external_evm_publication_report(
                        &plan,
                        "FINAL_CHAIN_EVM_PUBLICATION_HEAD_MISMATCH",
                    ));
                }
                let execution_status = self.execution_status()?;
                if plan.period == current_head {
                    self.insert_dpos_snapshot(
                        plan.period,
                        decode_dpos_snapshot_rlp(&plan.dpos_snapshot_rlp)?,
                    )?;
                    self.insert_account_snapshot(
                        plan.period,
                        decode_account_snapshot_rlp(&plan.account_snapshot_rlp)?,
                    )?;
                    self.reload_rewards_stats_runtime_after_publication()?;
                }
                return Ok(FinalChainExternalEvmPublicationReport {
                    request_id: plan.request_id,
                    plan_id: plan.plan_id,
                    period: plan.period,
                    block_hash: plan.block_hash,
                    executed_dag_block_count: execution_status.executed_dag_block_count,
                    executed_transaction_count: execution_status.executed_transaction_count,
                    dpos_snapshot_status: FINAL_CHAIN_EVM_PUBLICATION_SNAPSHOT_STATUS_AVAILABLE,
                    account_snapshot_status: FINAL_CHAIN_EVM_PUBLICATION_SNAPSHOT_STATUS_AVAILABLE,
                    status: FINAL_CHAIN_EVM_PUBLICATION_STATUS_ALREADY_APPLIED,
                    error_code: String::new(),
                    ..Default::default()
                });
            }
            return Ok(rejected_external_evm_publication_report(
                &plan,
                "FINAL_CHAIN_EVM_PUBLICATION_EXISTING_BLOCK_CONFLICT",
            ));
        }
        if indexed_period_for_hash.is_some() {
            return Ok(rejected_external_evm_publication_report(
                &plan,
                "FINAL_CHAIN_EVM_PUBLICATION_EXISTING_HASH_CONFLICT",
            ));
        }

        let expected_period = current_head
            .checked_next()
            .ok_or_else(|| anyhow::anyhow!("final-chain last block overflow"))?;
        if plan.period != expected_period {
            return Ok(rejected_external_evm_publication_report(
                &plan,
                "FINAL_CHAIN_EVM_PUBLICATION_HEAD_MISMATCH",
            ));
        }
        anyhow::ensure!(
            !plan.dpos_snapshot_rlp.is_empty(),
            "FINAL_CHAIN_EVM_PUBLICATION_DPOS_PROJECTION_MISSING"
        );
        let dpos_snapshot = decode_dpos_snapshot_rlp(&plan.dpos_snapshot_rlp)?;
        anyhow::ensure!(
            !plan.account_snapshot_rlp.is_empty(),
            "FINAL_CHAIN_EVM_PUBLICATION_ACCOUNT_PROJECTION_MISSING"
        );
        let account_snapshot = decode_account_snapshot_rlp(&plan.account_snapshot_rlp)?;

        for publication in &plan.transaction_publications {
            if publication.is_system {
                anyhow::ensure!(
                    !publication.transaction_rlp.is_empty(),
                    "FINAL_CHAIN_EVM_PUBLICATION_SYSTEM_TRANSACTION_PAYLOAD_MISSING"
                );
                use tiny_keccak::{Hasher, Keccak};
                let mut hasher = Keccak::v256();
                hasher.update(&publication.transaction_rlp);
                let mut canonical_hash = [0u8; 32];
                hasher.finalize(&mut canonical_hash);
                anyhow::ensure!(
                    canonical_hash == publication.transaction_hash,
                    "FINAL_CHAIN_EVM_PUBLICATION_SYSTEM_TRANSACTION_HASH_MISMATCH"
                );
            }
        }

        let execution_status = self
            .finalization_execution_status(plan.executed_dag_blocks, plan.executed_transactions)?;
        let batch =
            self.prepare_publication_batch(&plan, execution_status, rewards_stats_update)?;
        self.storage.commit_write_batch_with_sync(batch, false)?;
        self.insert_dpos_snapshot(plan.period, dpos_snapshot)?;
        self.insert_account_snapshot(plan.period, account_snapshot)?;
        self.reload_rewards_stats_runtime_after_publication()?;
        if clear_pending_publication {
            self.storage
                .final_chain()
                .delete_external_evm_pending_publication()?;
        }

        Ok(FinalChainExternalEvmPublicationReport {
            request_id: plan.request_id,
            plan_id: plan.plan_id,
            period: plan.period,
            block_hash: plan.block_hash,
            executed_dag_block_count: execution_status.executed_dag_block_count,
            executed_transaction_count: execution_status.executed_transaction_count,
            dpos_snapshot_status: FINAL_CHAIN_EVM_PUBLICATION_SNAPSHOT_STATUS_AVAILABLE,
            account_snapshot_status: FINAL_CHAIN_EVM_PUBLICATION_SNAPSHOT_STATUS_AVAILABLE,
            status: FINAL_CHAIN_EVM_PUBLICATION_STATUS_APPLIED,
            error_code: String::new(),
            ..Default::default()
        })
    }

    /// Maps the validated plan to one atomic storage batch without committing it.
    pub(super) fn prepare_publication_batch(
        &self,
        plan: &FinalChainExternalEvmPublicationPlan,
        status: FinalChainExecutionStatus,
        rewards: Option<FinalChainRewardsStatsUpdate<'_>>,
    ) -> anyhow::Result<rustaxa_storage::StorageWriteBatch> {
        let indexes = plan
            .transaction_publications
            .iter()
            .map(|tx| FinalChainTransactionIndexUpdate {
                transaction_hash: H256(tx.transaction_hash),
                position: tx.position.as_u32(),
                is_system: tx.is_system,
                system_transaction_rlp: tx.is_system.then_some(tx.transaction_rlp.as_slice()),
                receipt_rlp: &tx.receipt_rlp,
            })
            .collect::<Vec<_>>();
        let update = plan.proposal_period_dag_level_update.has_update.then_some(
            FinalChainProposalPeriodDagLevelUpdate {
                level: plan.proposal_period_dag_level_update.level,
                period: plan.period.as_u64(),
            },
        );
        self.storage
            .final_chain()
            .prepare_block(FinalChainBlockPublication {
                dpos_snapshot_rlp: Some(&plan.dpos_snapshot_rlp),
                account_snapshot_rlp: Some(&plan.account_snapshot_rlp),
                execution_status: Some(status),
                rewards_stats_update: rewards,
                log_bloom_index_update: Some(FinalChainLogBloomIndexUpdate {
                    block_number: plan.period.as_u64(),
                    bloom: &plan.indexed_log_bloom,
                }),
                transaction_index_updates: &indexes,
                period_system_transactions_update: Some(FinalChainPeriodSystemTransactionsUpdate {
                    period: plan.period.as_u64(),
                    hashes_rlp: &plan.system_transaction_hashes_rlp,
                }),
                proposal_period_dag_level_update: update,
                ..FinalChainBlockPublication::new(
                    plan.period.as_u64(),
                    H256(plan.block_hash),
                    &plan.stored_header_rlp,
                    &plan.receipts_rlp,
                )
            })
    }
}
