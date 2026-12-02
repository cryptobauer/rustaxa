//! Verifies and admits public and validated transactions against native state.

use super::*;

/// CXX-free facts for one validated transaction admission attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionServiceValidatedAdmissionFact {
    /// Canonical transaction identity.
    pub tx_hash: H256,
    /// Transaction nonce decoded from the canonical envelope.
    pub transaction_nonce: U256,
    /// Maximum account debit implied by the transaction.
    pub transaction_cost: U256,
    /// Transaction gas limit.
    pub gas_limit: u64,
    /// Current proposal DAG gas limit.
    pub proposal_dag_gas_limit: u64,
    /// Whether invalid latest-state transactions may remain non-proposable.
    pub insert_non_proposable: bool,
}

/// Latest FinalChain facts supplied by the retained external execution boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionServiceFinalChainAdmissionFact {
    /// Whether the sender account exists.
    pub account_found: bool,
    /// Latest sender nonce.
    pub account_nonce: U256,
    /// Latest sender balance.
    pub account_balance: U256,
    /// Finalized transaction period when the hash is already finalized.
    pub finalized_period: Option<u64>,
}

/// Native result of one transaction admission command.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionServiceAdmissionReport {
    /// Public insertion status selected after queue mutation.
    pub insert_status: TransactionManagerInsertTransactionStatus,
    /// Queue mutation status.
    pub transaction_status: TransactionQueueInsertStatus,
    /// Finalized period for an already-finalized transaction.
    pub finalized_period: Option<u64>,
    /// Hash inserted into the queue, when insertion published one.
    pub inserted_hash: Option<H256>,
    /// Whether the retained shell should emit its transaction-added event.
    pub emit_transaction_added: bool,
}

/// Legacy public result text selected by native admission behavior.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionServicePublicInsertResult {
    /// Whether public insertion succeeded.
    pub accepted: bool,
    /// Stable legacy message, empty on success.
    pub message: String,
}

/// Native result of public precheck, verification, and admission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionServicePublicAdmissionReport {
    /// Deterministic verification status.
    pub verification_status: TransactionManagerVerifyTransactionStatus,
    /// Transaction chain identifier.
    pub verification_chain_id: u64,
    /// Configured chain identifier.
    pub verification_expected_chain_id: u64,
    /// Public compatibility result.
    pub public_result: TransactionServicePublicInsertResult,
    /// Admission result; absent when verification rejected the transaction.
    pub admission: Option<TransactionServiceAdmissionReport>,
}

fn public_verification_result(
    status: TransactionManagerVerifyTransactionStatus,
    chain_id: u64,
    expected_chain_id: u64,
) -> TransactionServicePublicInsertResult {
    let message = match status {
        TransactionManagerVerifyTransactionStatus::Accepted => "",
        TransactionManagerVerifyTransactionStatus::ChainIdMismatch => {
            return TransactionServicePublicInsertResult {
                accepted: false,
                message: format!("chain_id mismatch {chain_id} {expected_chain_id}"),
            };
        }
        TransactionManagerVerifyTransactionStatus::InvalidGas => "invalid gas",
        TransactionManagerVerifyTransactionStatus::IntrinsicGasNotCovered => {
            "intrinsic gas too low"
        }
        TransactionManagerVerifyTransactionStatus::InvalidSignature => "invalid signature",
        TransactionManagerVerifyTransactionStatus::GasPriceTooLow => "gas_price too low",
    };
    TransactionServicePublicInsertResult {
        accepted: status == TransactionManagerVerifyTransactionStatus::Accepted,
        message: message.to_string(),
    }
}

fn public_insert_result(
    admission: &TransactionServiceAdmissionReport,
) -> TransactionServicePublicInsertResult {
    match admission.insert_status {
        TransactionManagerInsertTransactionStatus::Accepted => {
            TransactionServicePublicInsertResult {
                accepted: true,
                message: String::new(),
            }
        }
        TransactionManagerInsertTransactionStatus::AlreadyKnown => {
            TransactionServicePublicInsertResult {
                accepted: false,
                message: "Transaction already in transactions pool".to_string(),
            }
        }
        TransactionManagerInsertTransactionStatus::AlreadyFinalized => {
            TransactionServicePublicInsertResult {
                accepted: false,
                message: format!(
                    "Transaction already finalized in period{}",
                    admission.finalized_period.unwrap_or_default()
                ),
            }
        }
        TransactionManagerInsertTransactionStatus::CouldNotInsert => {
            TransactionServicePublicInsertResult {
                accepted: false,
                message: "Transaction could not be inserted".to_string(),
            }
        }
    }
}

impl TransactionServiceState {
    /// Returns deterministic hash-known state as seen by the Rust runtime.
    pub(crate) fn is_transaction_known(&self, hash: [u8; 32]) -> Result<bool> {
        let hash = H256::from(hash);
        self.sidecar
            .is_transaction_known(TransactionManagerKnownFact {
                hash,
                queue_known: self.queue.is_transaction_known(hash),
            })
    }

    pub(super) fn execute_admission(
        &mut self,
        fact: TransactionServiceValidatedAdmissionFact,
        final_chain_fact: TransactionServiceFinalChainAdmissionFact,
        entry: TransactionQueueEntry,
    ) -> Result<TransactionServiceAdmissionReport> {
        ensure!(
            entry.hash == fact.tx_hash,
            "TM_RUNTIME_VALIDATED_INSERT_HASH_MISMATCH"
        );
        ensure!(
            entry.nonce == fact.transaction_nonce,
            "TM_RUNTIME_VALIDATED_INSERT_NONCE_MISMATCH"
        );
        ensure!(
            entry.gas == fact.gas_limit,
            "TM_RUNTIME_VALIDATED_INSERT_GAS_MISMATCH"
        );

        let plan = plan_validated_insert(TransactionManagerValidatedInsertFact {
            tx_hash: fact.tx_hash,
            transaction_nonce: fact.transaction_nonce,
            transaction_cost: fact.transaction_cost,
            gas_limit: fact.gas_limit,
            propose_dag_gas_limit: fact.proposal_dag_gas_limit,
            insert_non_proposable: fact.insert_non_proposable,
            in_non_finalized_cache: self.sidecar.contains_non_finalized(fact.tx_hash),
            in_recently_finalized_cache: self.sidecar.contains_recently_finalized(fact.tx_hash),
            account_found: final_chain_fact.account_found,
            account_nonce: final_chain_fact.account_nonce,
            account_balance: final_chain_fact.account_balance,
        })?;

        let (queue_status, inserted_hash) = if plan.should_insert_queue {
            let outcome = self.queue.insert(entry, plan.queue_proposable)?;
            if outcome.status == TransactionQueueInsertStatus::Overflow
                || !outcome.overflow_removed_hashes.is_empty()
            {
                self.last_drop_observed = Some(Instant::now());
                self.pool_evictions.overflow = self
                    .pool_evictions
                    .overflow
                    .saturating_add(outcome.overflow_removed_hashes.len() as u64);
            }
            (outcome.status, outcome.inserted_hash)
        } else {
            (plan.status, None)
        };
        let insert = plan_insert_transaction(TransactionManagerInsertTransactionFact {
            tx_hash: fact.tx_hash,
            hash_known: false,
            queue_status,
            has_finalized_period: final_chain_fact.finalized_period.is_some(),
            finalized_period: final_chain_fact.finalized_period.unwrap_or_default(),
        })?;

        Ok(TransactionServiceAdmissionReport {
            insert_status: insert.status,
            transaction_status: queue_status,
            finalized_period: insert.finalized_period,
            inserted_hash,
            emit_transaction_added: plan.emit_transaction_added
                && queue_status == TransactionQueueInsertStatus::Inserted,
        })
    }

    pub(super) fn execute_public_admission(
        &mut self,
        verify_fact: TransactionManagerVerifyTransactionFact,
        admission_fact: TransactionServiceValidatedAdmissionFact,
        final_chain_fact: TransactionServiceFinalChainAdmissionFact,
        entry: TransactionQueueEntry,
    ) -> Result<TransactionServicePublicAdmissionReport> {
        ensure!(
            verify_fact.tx_hash == admission_fact.tx_hash,
            "TM_RUNTIME_PUBLIC_INSERT_VERIFY_HASH_MISMATCH"
        );
        let chain_id = verify_fact.chain_id;
        let expected_chain_id = verify_fact.expected_chain_id;
        let hash_known = self
            .sidecar
            .is_transaction_known(TransactionManagerKnownFact {
                hash: verify_fact.tx_hash,
                queue_known: self.queue.is_transaction_known(verify_fact.tx_hash),
            })
            .context("TM_RUNTIME_INSERT_PRECHECK_KNOWN_CHECK_FAILED")?;
        let precheck = plan_insert_transaction(TransactionManagerInsertTransactionFact {
            tx_hash: verify_fact.tx_hash,
            hash_known,
            queue_status: TransactionQueueInsertStatus::Inserted,
            has_finalized_period: false,
            finalized_period: 0,
        })?;
        if precheck.status != TransactionManagerInsertTransactionStatus::Accepted {
            let admission = TransactionServiceAdmissionReport {
                insert_status: precheck.status,
                transaction_status: if precheck.status
                    == TransactionManagerInsertTransactionStatus::AlreadyKnown
                {
                    TransactionQueueInsertStatus::Known
                } else {
                    TransactionQueueInsertStatus::Inserted
                },
                finalized_period: precheck.finalized_period,
                inserted_hash: None,
                emit_transaction_added: false,
            };
            return Ok(TransactionServicePublicAdmissionReport {
                verification_status: TransactionManagerVerifyTransactionStatus::Accepted,
                verification_chain_id: chain_id,
                verification_expected_chain_id: expected_chain_id,
                public_result: public_insert_result(&admission),
                admission: Some(admission),
            });
        }

        let verification = plan_verify_transaction(verify_fact)?;
        if verification.status != TransactionManagerVerifyTransactionStatus::Accepted {
            return Ok(TransactionServicePublicAdmissionReport {
                verification_status: verification.status,
                verification_chain_id: chain_id,
                verification_expected_chain_id: expected_chain_id,
                public_result: public_verification_result(
                    verification.status,
                    chain_id,
                    expected_chain_id,
                ),
                admission: None,
            });
        }

        let admission = self.execute_admission(admission_fact, final_chain_fact, entry)?;
        Ok(TransactionServicePublicAdmissionReport {
            verification_status: TransactionManagerVerifyTransactionStatus::Accepted,
            verification_chain_id: chain_id,
            verification_expected_chain_id: expected_chain_id,
            public_result: public_insert_result(&admission),
            admission: Some(admission),
        })
    }
}
