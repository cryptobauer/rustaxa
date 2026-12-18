//! Admits public transactions and accesses native transaction queue and storage views.

use rustaxa_types::validator_signals::network::PeerTransactionOutcome as MemberOutcome;

use super::*;

/// Canonical public transaction submitted to the native application owner.
///
/// Rust decodes, hashes, and recovers the signed legacy envelope. The remaining
/// fields are immutable chain-policy facts selected by node configuration and
/// the observed FinalChain height; callers cannot supply decoded transaction
/// fields that disagree with `transaction_rlp`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublicTransactionSubmissionRequest {
    /// Canonical signed legacy transaction RLP.
    pub transaction_rlp: Vec<u8>,
    /// Configured replay-protection chain identifier.
    pub expected_chain_id: u64,
    /// Maximum transaction gas permitted at `last_block_number`.
    pub maximum_gas_limit: u64,
    /// Minimum transaction gas price permitted at `last_block_number`.
    pub minimum_gas_price: U256,
    /// FinalChain head used for hardfork validation and queue expiry metadata.
    pub last_block_number: u64,
    /// Whether Cornus transaction validation is active at the supplied head.
    pub cornus_active: bool,
}

/// Chain rules for admission at one finalized head.
pub(crate) struct PublicTransactionRules {
    pub(crate) expected_chain_id: u64,
    pub(crate) maximum_gas_limit: u64,
    pub(crate) minimum_gas_price: U256,
    pub(crate) last_block_number: u64,
    pub(crate) cornus_active: bool,
}

impl PublicTransactionSubmissionRequest {
    /// Separates canonical input bytes from the policy supplied by the caller.
    pub(crate) fn into_parts(self) -> (Vec<u8>, PublicTransactionRules) {
        (
            self.transaction_rlp,
            PublicTransactionRules {
                expected_chain_id: self.expected_chain_id,
                maximum_gas_limit: self.maximum_gas_limit,
                minimum_gas_price: self.minimum_gas_price,
                last_block_number: self.last_block_number,
                cornus_active: self.cornus_active,
            },
        )
    }
}

/// Crate-private external-EVM facts needed to admit one canonical public transaction.
///
/// The address is repeated so the native operation can reject reordered or
/// stale host reports before mutating queue state. A missing account carries
/// zero nonce and balance. `finalized_period` identifies an already-finalized
/// transaction and preserves duplicate/public-result behavior.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PublicTransactionFinalChainFacts {
    pub sender: [u8; 20],
    pub account_found: bool,
    pub account_nonce: U256,
    pub account_balance: U256,
    pub finalized_period: Option<u64>,
}

/// Operation-shaped public submission result.
///
/// `transaction_observed` is an exact leaf effect: when true the public event
/// adapter emits the transaction hash once. Duplicate, rejected, malformed,
/// and overflow paths never request observer publication. The queue mutation
/// is already complete when this value is returned.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublicTransactionSubmissionReport {
    pub transaction_hash: H256,
    pub accepted: bool,
    pub message: String,
    pub verification_status: crate::transaction::manager::TransactionManagerVerifyTransactionStatus,
    pub queue_status: Option<crate::transaction::queue::TransactionQueueInsertStatus>,
    pub transaction_observed: bool,
}

/// Lock-coherent live transaction-pool facts for public and operational clients.
///
/// The snapshot contains no queue entries or mutable manager state. Counts and
/// pressure flags are sampled during one native transaction lock epoch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionPoolStatus {
    pub transaction_count: u64,
    pub queue_size: u64,
    pub non_finalized_size: u64,
    pub gas_price_bid: [u8; 32],
    pub transactions_dropped: bool,
    pub non_proposable_over_limit: bool,
    pub evictions: crate::PoolEvictionCounts,
}

/// Canonical queued transaction selected for periodic gossip.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionGossipEntry {
    pub hash: H256,
    pub transaction_rlp: Vec<u8>,
}

/// One deterministic proposer-account group for periodic gossip.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionGossipAccount {
    pub sender: H160,
    pub transactions: Vec<TransactionGossipEntry>,
}

impl DagTransactionService {
    /// Returns the transaction owner's queue-aware gas-price bid.
    pub fn transaction_gas_price_bid(&self) -> Result<[u8; 32]> {
        self.transaction.gas_price_bid()
    }

    /// Admits a decoded public transaction under the rules for the observed head.
    ///
    /// A missing sender, an account mismatch, cost overflow, or a lock failure returns an error
    /// before insertion. Rejected transactions return a report. A duplicate leaves the queue
    /// unchanged and does not emit another observer event.
    pub(crate) fn submit_decoded_public_transaction(
        &self,
        envelope: LegacyTransactionEnvelope,
        rules: PublicTransactionRules,
        final_chain: PublicTransactionFinalChainFacts,
    ) -> Result<(PublicTransactionSubmissionReport, MemberOutcome)> {
        let sender = envelope
            .sender
            .context("PUBLIC_TRANSACTION_SENDER_MISSING")?;
        ensure!(
            sender.0 == final_chain.sender,
            "PUBLIC_TRANSACTION_FINAL_CHAIN_SENDER_MISMATCH"
        );
        let transaction_cost = envelope.cost().context("PUBLIC_TRANSACTION_COST_FAILED")?;
        let hash = envelope.hash;
        let verification = TransactionManagerVerifyTransactionFact {
            tx_hash: hash,
            chain_id: envelope.chain_id,
            expected_chain_id: rules.expected_chain_id,
            gas_limit: envelope.gas,
            max_gas_limit: rules.maximum_gas_limit,
            last_block_number: rules.last_block_number,
            cornus_active: rules.cornus_active,
            intrinsic_gas_covered: envelope.intrinsic_gas_covered,
            signature_valid: envelope.signature_valid,
            gas_price: envelope.gas_price,
            minimum_gas_price: rules.minimum_gas_price,
        };
        let admission = TransactionServiceValidatedAdmissionFact {
            tx_hash: hash,
            transaction_nonce: envelope.nonce,
            transaction_cost,
            gas_limit: envelope.gas,
            proposal_dag_gas_limit: self.transaction_proposal_dag_gas_limit()?,
            insert_non_proposable: false,
        };
        let entry = TransactionQueueEntry {
            hash,
            sender,
            nonce: envelope.nonce,
            gas_price: envelope.gas_price,
            gas: envelope.gas,
            data_size: envelope.data.len() as u64,
            rlp: envelope.rlp,
            last_block_number: rules.last_block_number,
        };
        let report = self.transaction.execute_public_admission(
            verification,
            admission,
            TransactionServiceFinalChainAdmissionFact {
                account_found: final_chain.account_found,
                account_nonce: final_chain.account_nonce,
                account_balance: final_chain.account_balance,
                finalized_period: final_chain.finalized_period,
            },
            entry,
        )?;
        use crate::transaction::manager::{
            TransactionManagerInsertTransactionStatus as InsertStatus,
            TransactionManagerVerifyTransactionStatus as VerificationStatus,
        };
        use crate::transaction::queue::TransactionQueueInsertStatus;
        let outcome = match report.verification_status {
            VerificationStatus::ChainIdMismatch => MemberOutcome::ChainIdMismatch,
            VerificationStatus::InvalidGas => MemberOutcome::InvalidGas,
            VerificationStatus::IntrinsicGasNotCovered => MemberOutcome::IntrinsicGas,
            VerificationStatus::InvalidSignature => MemberOutcome::Signature,
            VerificationStatus::GasPriceTooLow => MemberOutcome::GasPrice,
            VerificationStatus::Accepted => match &report.admission {
                Some(admission) if admission.inserted_hash.is_some() => MemberOutcome::Fresh,
                Some(admission)
                    if matches!(
                        admission.insert_status,
                        InsertStatus::AlreadyKnown | InsertStatus::AlreadyFinalized
                    ) =>
                {
                    MemberOutcome::Known
                }
                Some(admission)
                    if admission.transaction_status == TransactionQueueInsertStatus::Overflow =>
                {
                    MemberOutcome::Overflow
                }
                _ => MemberOutcome::PoolRejected,
            },
        };
        Ok((
            PublicTransactionSubmissionReport {
                transaction_hash: hash,
                accepted: report.public_result.accepted,
                message: report.public_result.message,
                verification_status: report.verification_status,
                queue_status: report
                    .admission
                    .as_ref()
                    .map(|value| value.transaction_status),
                transaction_observed: report
                    .admission
                    .as_ref()
                    .is_some_and(|value| value.emit_transaction_added),
            },
            outcome,
        ))
    }

    pub(crate) fn transactions_are_proposable(&self, hashes: &[H256]) -> Result<bool> {
        Ok(self.transaction.lock()?.transactions_are_proposable(hashes))
    }

    /// Returns one lock-coherent transaction-pool status snapshot.
    pub fn transaction_pool_status(&self) -> Result<TransactionPoolStatus> {
        let transaction = self.transaction.lock()?;
        Ok(TransactionPoolStatus {
            transaction_count: transaction.transaction_count(),
            queue_size: transaction.queue_size() as u64,
            non_finalized_size: transaction.non_finalized_size() as u64,
            gas_price_bid: transaction.gas_price_bid(),
            transactions_dropped: transaction.queue_transactions_dropped(),
            non_proposable_over_limit: transaction.queue_non_proposable_over_limit(),
            evictions: transaction.pool_evictions,
        })
    }

    pub(crate) fn periodic_gossip(
        &self,
        second_lane: bool,
        peers: &[&crate::transaction::queue::PeerKnowledge],
    ) -> Result<Vec<TransactionGossipAccount>> {
        let mut transaction = self.transaction.lock()?;
        Ok(transaction
            .queue
            .gossip_groups(5_500, second_lane, peers)
            .into_iter()
            .map(|group| TransactionGossipAccount {
                sender: group[0].sender,
                transactions: group
                    .into_iter()
                    .map(|entry| TransactionGossipEntry {
                        hash: entry.hash,
                        transaction_rlp: entry.rlp.clone(),
                    })
                    .collect(),
            })
            .collect())
    }

    /// Returns a bounded address-ordered gossip snapshot.
    ///
    /// Accounts follow address order and transactions follow nonce order
    /// within each account. The global limit is 5,500 transactions.
    pub fn transaction_gossip_snapshot(
        &self,
        max_count: u64,
    ) -> Result<Vec<TransactionGossipAccount>> {
        let transaction = self.transaction.lock()?;
        let mut remaining = max_count.min(5_500) as usize;
        let mut result = Vec::new();
        for group in transaction.queue.transaction_groups() {
            if remaining == 0 {
                break;
            }
            let mut group = group.take(remaining).peekable();
            let Some(first) = group.peek() else { continue };
            let sender = first.sender;
            let mut transactions = Vec::with_capacity(group.size_hint().1.unwrap_or(0));
            transactions.extend(group.map(|entry| TransactionGossipEntry {
                hash: entry.hash,
                transaction_rlp: entry.rlp.clone(),
            }));
            remaining -= transactions.len();
            result.push(TransactionGossipAccount {
                sender,
                transactions,
            });
        }
        Ok(result)
    }

    /// Returns the proposal gas-weight limit owned by the native transaction service.
    pub fn transaction_proposal_dag_gas_limit(&self) -> Result<u64> {
        Ok(self.transaction.lock()?.proposal_dag_gas_limit)
    }

    /// Executes validated transaction admission inside the native lock owner.
    pub fn transaction_execute_admission(
        &self,
        fact: TransactionServiceValidatedAdmissionFact,
        final_chain_fact: TransactionServiceFinalChainAdmissionFact,
        entry: TransactionQueueEntry,
    ) -> Result<TransactionServiceAdmissionReport> {
        self.transaction
            .execute_admission(fact, final_chain_fact, entry)
    }
}
