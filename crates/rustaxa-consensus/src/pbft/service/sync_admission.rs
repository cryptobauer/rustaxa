//! Validates active sync session facts against FinalChain and the native transaction index.

use super::*;

impl PbftService {
    /// Starts a manager-owned synced-period admission cursor when bootstrap is ready.
    ///
    /// The immutable candidate facts move directly into the native manager
    /// owner. A pending bootstrap rejects the command without allocating or
    /// replacing a session.
    pub fn begin_pbft_sync_admission(
        &self,
        fact: crate::pbft::sync::PbftSyncAdmissionInitialFact,
    ) -> bool {
        if !self.is_ready() {
            return false;
        }
        self.manager.begin_pbft_sync_admission(fact);
        true
    }

    /// Returns the current native synced-period admission step.
    ///
    /// `None` denotes either an incomplete bootstrap or no active cursor.
    /// Terminal/error steps are returned once and consumed by the manager.
    pub fn pbft_sync_admission_next(
        &self,
    ) -> Option<crate::pbft::sync::PbftSyncAdmissionSessionStep> {
        self.is_ready()
            .then(|| self.manager.pbft_sync_admission_next())
            .flatten()
    }

    /// Reports one non-transaction validation fact to the native admission cursor.
    ///
    /// Unknown or stale reports are converted by the native session into a
    /// terminal contract error and consume the cursor.
    pub fn report_pbft_sync_admission_status(
        &self,
        cursor: u32,
        check: crate::pbft::sync::PbftSyncProcessRuntimeNextCheck,
        final_chain_status: crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus,
        fact_status: crate::pbft::sync::PbftSyncFactStatus,
    ) -> Option<crate::pbft::sync::PbftSyncAdmissionSessionStep> {
        self.manager.report_pbft_sync_admission_status(
            cursor,
            check,
            final_chain_status,
            fact_status,
        )
    }

    /// Validates the exact active PBFT sync FinalChain hash and continues rewards.
    ///
    /// Generation, cursor, block period, and candidate hash are captured under
    /// the manager lock entirely from immutable session facts. The delayed
    /// FinalChain hash lookup runs after releasing that lock. Exact reporting
    /// atomically captures a resulting reward request, whose selection also
    /// runs unlocked and exact-reports through the existing continuation.
    /// Period-zero, missing, matching, and mismatching hashes preserve native
    /// FinalChain semantics. Infrastructure failure exact-aborts only the
    /// captured request; stale success or failure returns `None` without
    /// consuming a replacement session or exposing reward records.
    pub fn validate_pbft_sync_admission_final_chain_hash(
        &self,
        final_chain: &FinalChain,
    ) -> Option<(
        crate::pbft::sync::PbftSyncAdmissionSessionStep,
        Vec<crate::pbft_vote_payload::PbftVotePayloadRecord>,
        crate::pbft::manager::PbftManagerFinalChainHashValidationResult,
    )> {
        self.validate_pbft_sync_admission_final_chain_hash_with(final_chain, || {})
    }

    pub(super) fn validate_pbft_sync_admission_final_chain_hash_with(
        &self,
        final_chain: &FinalChain,
        after_capture: impl FnOnce(),
    ) -> Option<(
        crate::pbft::sync::PbftSyncAdmissionSessionStep,
        Vec<crate::pbft_vote_payload::PbftVotePayloadRecord>,
        crate::pbft::manager::PbftManagerFinalChainHashValidationResult,
    )> {
        if !self.is_ready() {
            return None;
        }
        let identity = self
            .manager
            .pbft_sync_admission_final_chain_hash_request()?;
        after_capture();
        let expected = (|| -> Result<_> {
            let expected = final_chain.pbft_final_chain_hash(identity.block_period)?;
            let candidate = identity.candidate_final_chain_hash.0;
            if expected.is_some_and(|hash| hash != candidate)
                && final_chain
                    .matches_first_legacy_sync_commitment(identity.block_period, candidate)?
            {
                return Ok(Some(candidate));
            }
            Ok(expected)
        })();
        let expected = match expected {
            Ok(expected) => expected,
            Err(error) => {
                let step = self
                    .manager
                    .abort_pbft_sync_admission_final_chain_hash_exact(identity)?;
                return Some((
                    step,
                    Vec::new(),
                    crate::pbft::manager::PbftManagerFinalChainHashValidationResult {
                        status: crate::pbft::manager::PbftManagerFinalChainHashStatus::Unknown,
                        expected_hash: H256::zero(),
                        error_code: error.to_string(),
                    },
                ));
            }
        };
        let validation = match expected {
            Some(expected) if H256(expected) == identity.candidate_final_chain_hash => {
                crate::pbft::manager::PbftManagerFinalChainHashValidationResult {
                    status: crate::pbft::manager::PbftManagerFinalChainHashStatus::Valid,
                    expected_hash: H256(expected),
                    error_code: String::new(),
                }
            }
            Some(expected) => crate::pbft::manager::PbftManagerFinalChainHashValidationResult {
                status: crate::pbft::manager::PbftManagerFinalChainHashStatus::Invalid,
                expected_hash: H256(expected),
                error_code: "PBFT_MANAGER_FINAL_CHAIN_HASH_MISMATCH".to_string(),
            },
            None => crate::pbft::manager::PbftManagerFinalChainHashValidationResult {
                status: crate::pbft::manager::PbftManagerFinalChainHashStatus::Missing,
                expected_hash: H256::zero(),
                error_code: "PBFT_MANAGER_FINAL_CHAIN_HASH_MISSING".to_string(),
            },
        };
        let runtime_status = match validation.status {
            crate::pbft::manager::PbftManagerFinalChainHashStatus::Valid => {
                crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus::Valid
            }
            crate::pbft::manager::PbftManagerFinalChainHashStatus::Missing => {
                crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus::Missing
            }
            crate::pbft::manager::PbftManagerFinalChainHashStatus::Invalid => {
                crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus::Invalid
            }
            crate::pbft::manager::PbftManagerFinalChainHashStatus::Unknown => {
                crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus::Unknown
            }
        };
        let (step, reward_identity) = self
            .manager
            .report_pbft_sync_admission_final_chain_hash_exact(identity, runtime_status)?;
        let (step, records) = match reward_identity {
            Some(identity) => self.select_and_report_pbft_sync_reward_votes(identity)?,
            None => (step, Vec::new()),
        };
        Some((step, records, validation))
    }

    /// Validates and applies the exact pillar-vote bundle requested by PBFT sync.
    ///
    /// The pending generation, cursor, and required PBFT block period are
    /// captured under the manager lock. Pillar inspection, FinalChain weight
    /// queries, and generation-bound pillar apply then run without that lock.
    /// Empty input, period zero, unavailable pillar state, deterministic bundle
    /// rejection, insertion failure, and every infrastructure error map to the
    /// legacy invalid fact. The result is reported only if the same admission
    /// identity is still pending; a stale replacement returns `None` without
    /// mutating the new cursor.
    pub fn validate_pbft_sync_admission_pillar_votes(
        &self,
        final_chain: &FinalChain,
        vote_rlps: Vec<PillarVoteRlpPayload>,
    ) -> Option<crate::pbft::sync::PbftSyncAdmissionSessionStep> {
        if !self.is_ready() {
            return None;
        }
        let identity = self.manager.pbft_sync_admission_pillar_request()?;
        let valid = identity.required_votes_period != 0
            && !vote_rlps.is_empty()
            && self
                .apply_pillar_vote_bundle_with_final_chain(
                    final_chain,
                    vote_rlps,
                    identity.required_votes_period,
                )
                .is_ok_and(|plan| plan.status == 0 && !plan.insert_failed);
        self.manager.report_pbft_sync_admission_pillar_status_exact(
            identity,
            if valid {
                crate::pbft::sync::PbftSyncFactStatus::Valid
            } else {
                crate::pbft::sync::PbftSyncFactStatus::Invalid
            },
        )
    }

    /// Performs the transaction work requested by the active PBFT sync admission.
    ///
    /// The exact manager generation, cursor, and ordered finalized-lookup
    /// hashes are captured before releasing the manager lock. Native
    /// transaction filtering and supplied-transaction verification then run
    /// against the composed DAG/transaction service; latest FinalChain sender
    /// nonces are sampled for verification, with absent accounts contributing
    /// nonce zero. Transaction, storage, FinalChain, and nonce-width failures
    /// become a terminal abort only for the exact captured request. A result is
    /// applied only when the same request remains pending; stale success or
    /// failure returns `None` and cannot mutate a replacement session or queue.
    pub fn validate_pbft_sync_admission_transactions(
        &self,
        dag_transaction_service: &crate::dag_transaction_service::DagTransactionService,
        final_chain: &FinalChain,
        transactions: Vec<PeriodDataQueueTransactionIdentity>,
    ) -> Option<crate::pbft::sync::PbftSyncAdmissionSessionStep> {
        self.validate_pbft_sync_admission_transactions_with(
            dag_transaction_service,
            final_chain,
            transactions,
            || {},
        )
    }

    pub(super) fn validate_pbft_sync_admission_transactions_with(
        &self,
        dag_transaction_service: &crate::dag_transaction_service::DagTransactionService,
        final_chain: &FinalChain,
        transactions: Vec<PeriodDataQueueTransactionIdentity>,
        after_capture: impl FnOnce(),
    ) -> Option<crate::pbft::sync::PbftSyncAdmissionSessionStep> {
        if !self.is_ready() {
            return None;
        }
        let identity = self.manager.pbft_sync_admission_transaction_request()?;
        after_capture();

        let report = (|| -> Result<crate::pbft::sync::PbftSyncAdmissionTransactionReport> {
            let missing_transaction_hashes = dag_transaction_service
                .transaction_filter_non_finalized(
                    identity
                        .finalized_lookup_hashes
                        .iter()
                        .copied()
                        .enumerate()
                        .map(|(index, hash)| {
                            Ok(crate::transaction_service::TransactionServiceFinalizedFilterRequest {
                                input_index: u64::try_from(index)
                                    .context("PBFT_SYNC_TRANSACTION_LOOKUP_INDEX_OVERFLOW")?,
                                hash,
                            })
                        })
                        .collect::<Result<Vec<_>>>()?,
                )?
                .not_finalized
                .into_iter()
                .map(|action| action.hash)
                .collect();

            let mut verification_facts = Vec::with_capacity(transactions.len());
            for transaction in transactions {
                let sender_account_nonce = match final_chain.account(transaction.sender)? {
                    Some(account) => final_chain_nonce_as_u256(&account.nonce)?,
                    None => U256::zero(),
                };
                verification_facts.push(
                    crate::transaction_service::TransactionServiceVerifyNotFinalizedFact {
                        input_index: transaction.input_index,
                        hash: transaction.hash,
                        transaction_nonce: U256::from_big_endian(&transaction.transaction_nonce),
                        sender_account_nonce,
                    },
                );
            }
            let finalized =
                dag_transaction_service.transaction_verify_not_finalized(verification_facts)?;
            Ok(crate::pbft::sync::PbftSyncAdmissionTransactionReport {
                missing_transaction_hashes,
                finalized_transaction_hashes: finalized
                    .is_finalized
                    .then_some(finalized.hash)
                    .into_iter()
                    .collect(),
                contains_finalized_transactions: finalized.is_finalized,
            })
        })();
        match report {
            Ok(report) => self
                .manager
                .report_pbft_sync_admission_transactions_exact(identity, report),
            Err(_) => self
                .manager
                .abort_pbft_sync_admission_transactions_exact(identity),
        }
    }

    /// Aborts and consumes the current synced-period admission cursor.
    pub fn abort_pbft_sync_admission(
        &self,
    ) -> Option<crate::pbft::sync::PbftSyncAdmissionSessionStep> {
        self.manager.abort_pbft_sync_admission()
    }
}
