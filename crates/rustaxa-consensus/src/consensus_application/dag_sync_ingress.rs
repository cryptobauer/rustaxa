//! Validates a DAG sync bundle and publishes transactions referenced by accepted blocks.

use super::*;
use crate::dag_transaction_service::DecodedDagTransaction;
use std::collections::HashMap;

impl ConsensusIngressService {
    /// Validates one DAG-sync transaction without publishing it to the live
    /// queue. Known transactions preserve the legacy verification fast path;
    /// new transactions run canonical envelope policy only and become durable
    /// solely if a sequentially accepted DAG block references them.
    fn validate_dag_sync_transaction(
        &self,
        request: TransactionPacketIngressRequest,
    ) -> Result<(TransactionPacketIngressReport, DecodedDagTransaction)> {
        let _operation = self.composition.mutation()?;
        let transaction_rlp = request.submission.transaction_rlp;
        let envelope = match self.transaction_verification_cache.lookup(&transaction_rlp) {
            Some(verified) => verified,
            None => LegacyTransactionEnvelope::decode(&transaction_rlp)
                .context("DAG_SYNC_TRANSACTION_DECODE_FAILED")?,
        };
        let known = self.dag_transaction.transaction_is_known(envelope.hash.0)?;
        let verification = if known {
            TransactionManagerVerifyTransactionStatus::Accepted
        } else {
            plan_verify_transaction(TransactionManagerVerifyTransactionFact {
                tx_hash: envelope.hash,
                chain_id: envelope.chain_id,
                expected_chain_id: request.submission.expected_chain_id,
                gas_limit: envelope.gas,
                max_gas_limit: request.submission.maximum_gas_limit,
                last_block_number: request.submission.last_block_number,
                cornus_active: request.submission.cornus_active,
                intrinsic_gas_covered: envelope.intrinsic_gas_covered,
                signature_valid: envelope.signature_valid,
                gas_price: envelope.gas_price,
                minimum_gas_price: request.submission.minimum_gas_price,
            })?
            .status
        };
        let accepted = verification == TransactionManagerVerifyTransactionStatus::Accepted;
        let report = TransactionPacketIngressReport {
            submission: PublicTransactionSubmissionReport {
                transaction_hash: envelope.hash,
                accepted,
                message: if accepted {
                    String::new()
                } else {
                    "DAG_SYNC_TRANSACTION_REJECTED".to_owned()
                },
                verification_status: verification,
                queue_status: known.then_some(TransactionQueueInsertStatus::Known),
                transaction_observed: false,
            },
            peer_id: request.peer_id,
            observe_transaction: false,
            transaction_rlp,
        };
        Ok((report, DecodedDagTransaction::from_envelope(envelope)))
    }

    /// Validates bundle transactions, then commits only transactions referenced
    /// by each sequentially accepted DAG block.
    ///
    /// The first invalid transaction rejects the packet before any block-side
    /// mutation. A later block rejection retains prior block commits but never
    /// publishes transactions belonging only to that or subsequent blocks.
    pub fn ingest_dag_sync_packet<E: ConsensusExecutionPort>(
        &self,
        request: DagSyncIngressRequest,
        execution: &E,
    ) -> Result<DagSyncIngressReport> {
        self.ingest_dag_sync_packet_observed(
            request.transactions.into_iter(),
            request.blocks,
            execution,
            &mut None,
        )
    }

    pub(crate) fn ingest_dag_sync_packet_observed<E: ConsensusExecutionPort>(
        &self,
        requests: impl ExactSizeIterator<Item = TransactionPacketIngressRequest>,
        block_requests: Vec<DagBlockIngressRequest>,
        execution: &E,
        trace: &mut Option<&mut dyn DagIngressTrace>,
    ) -> Result<DagSyncIngressReport> {
        let _operation = self.composition.mutation()?;
        let mut payloads = SyncPayloads::new(requests.len());
        let transactions = if requests.len() == 0 {
            Vec::new()
        } else {
            observe_dag_ingress(
                trace,
                DagIngressStage::SyncTransactionValidation,
                || {
                    let mut transactions = Vec::with_capacity(requests.len());
                    for transaction in requests {
                        let (report, decoded) = self.validate_dag_sync_transaction(transaction)?;
                        payloads.insert(decoded);
                        let rejected = !report.submission.accepted;
                        transactions.push(report);
                        if rejected {
                            break;
                        }
                    }
                    Ok(transactions)
                },
                |reports| {
                    if reports
                        .last()
                        .is_some_and(|report| !report.submission.accepted)
                    {
                        DagIngressDecision::Rejected
                    } else {
                        DagIngressDecision::Passed
                    }
                },
            )?
        };
        if let Some(trace) = trace.as_mut() {
            for transaction in &transactions {
                trace.observe_transaction(transaction.submission.transaction_hash);
            }
        }
        if transactions
            .last()
            .is_some_and(|report| !report.submission.accepted)
        {
            return Ok(DagSyncIngressReport {
                transactions,
                blocks: Vec::new(),
                accepted: false,
            });
        }
        let mut blocks = Vec::with_capacity(block_requests.len());
        let mut accepted = true;
        let mut pending = block_requests.into_iter();
        while let Some(block) = pending.next() {
            let selected = observe_dag_ingress(
                trace,
                DagIngressStage::SyncTransactionSelection,
                || {
                    Ok(payloads.select(
                        &crate::dag::dag_block_transaction_hashes(&block.block_rlp)?,
                        pending.len() == 0,
                    ))
                },
                |_| DagIngressDecision::Passed,
            )?;
            let report =
                self.ingest_dag_block_with_payloads(block, execution, trace, None, Some(selected))?;
            accepted &= report.accepted;
            let rejected = !report.accepted;
            blocks.push(report);
            if rejected {
                break;
            }
        }
        Ok(DagSyncIngressReport {
            transactions,
            blocks,
            accepted,
        })
    }
}

/// Keep the signed facts contiguous. The index retains the first occurrence
/// even when a later attachment has the same transaction hash.
pub(super) struct SyncPayloads {
    positions: HashMap<H256, usize>,
    decoded: Vec<Option<DecodedDagTransaction>>,
}

impl SyncPayloads {
    pub(super) fn new(count: usize) -> Self {
        // An invalid first member can end validation before any index is needed.
        let capacity = count.min(8_192);
        Self {
            positions: HashMap::with_capacity(capacity),
            decoded: Vec::with_capacity(capacity),
        }
    }

    pub(super) fn insert(&mut self, transaction: DecodedDagTransaction) {
        self.positions.entry(transaction.hash()).or_insert_with(|| {
            self.decoded.push(Some(transaction));
            self.decoded.len() - 1
        });
    }

    pub(super) fn select(
        &mut self,
        hashes: &[H256],
        last: bool,
    ) -> HashMap<H256, DecodedDagTransaction> {
        let mut selected = HashMap::with_capacity(hashes.len().min(self.positions.len()));
        for hash in hashes {
            if let Some(&index) = self.positions.get(hash) {
                // Earlier blocks can share a transaction with a later block.
                let slot = &mut self.decoded[index];
                if last {
                    if let Some(tx) = slot.take() {
                        selected.insert(*hash, tx);
                    }
                } else if let Some(tx) = slot {
                    selected.entry(*hash).or_insert_with(|| tx.clone());
                }
            }
        }
        selected
    }
}
