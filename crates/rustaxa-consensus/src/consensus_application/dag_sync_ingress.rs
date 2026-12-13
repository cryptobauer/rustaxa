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
        self.ingest_dag_sync_packet_observed(request, execution, &mut None)
    }

    pub(crate) fn ingest_dag_sync_packet_observed<E: ConsensusExecutionPort>(
        &self,
        request: DagSyncIngressRequest,
        execution: &E,
        trace: &mut Option<&mut dyn DagIngressTrace>,
    ) -> Result<DagSyncIngressReport> {
        let _operation = self.composition.mutation()?;
        let mut payloads = HashMap::new();
        let transactions = if request.transactions.is_empty() {
            Vec::new()
        } else {
            observe_dag_ingress(
                trace,
                DagIngressStage::SyncTransactionValidation,
                || {
                    let mut transactions = Vec::with_capacity(request.transactions.len());
                    for transaction in request.transactions {
                        let (report, decoded) = self.validate_dag_sync_transaction(transaction)?;
                        payloads.entry(decoded.hash()).or_insert(decoded);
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
        let mut blocks = Vec::with_capacity(request.blocks.len());
        let mut accepted = true;
        for block in request.blocks {
            let selected = observe_dag_ingress(
                trace,
                DagIngressStage::SyncTransactionSelection,
                || {
                    Ok(select_dag_sync_transaction_payloads(
                        &crate::dag::dag_block_transaction_hashes(&block.block_rlp)?,
                        &payloads,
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

pub(super) fn select_dag_sync_transaction_payloads(
    block_hashes: &[H256],
    packet_payloads: &HashMap<H256, DecodedDagTransaction>,
) -> HashMap<H256, DecodedDagTransaction> {
    let mut selected = HashMap::new();
    for hash in block_hashes {
        if let Some(tx) = packet_payloads.get(hash) {
            selected.entry(*hash).or_insert_with(|| tx.clone());
        }
    }
    selected
}
