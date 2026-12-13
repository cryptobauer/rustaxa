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
        previous: &mut SyncPayloads,
        position: usize,
    ) -> Result<(TransactionPacketIngressReport, SyncMember)> {
        let _operation = self.composition.mutation()?;
        let transaction_rlp = request.submission.transaction_rlp;
        let member = if let Some(member) = previous.take_match(position, &transaction_rlp) {
            member
        } else {
            let envelope = match self.transaction_verification_cache.lookup(&transaction_rlp) {
                Some(verified) => verified,
                None => LegacyTransactionEnvelope::decode(&transaction_rlp)
                    .context("DAG_SYNC_TRANSACTION_DECODE_FAILED")?,
            };
            SyncMember::from_envelope(envelope)
        };
        let hash = member.decoded.hash();
        let known = self.dag_transaction.transaction_is_known(hash.0)?;
        let verification = if known {
            TransactionManagerVerifyTransactionStatus::Accepted
        } else {
            plan_verify_transaction(TransactionManagerVerifyTransactionFact {
                tx_hash: hash,
                chain_id: member.chain_id,
                expected_chain_id: request.submission.expected_chain_id,
                gas_limit: member.decoded.gas(),
                max_gas_limit: request.submission.maximum_gas_limit,
                last_block_number: request.submission.last_block_number,
                cornus_active: request.submission.cornus_active,
                intrinsic_gas_covered: member.intrinsic_gas_covered,
                signature_valid: member.signature_valid,
                gas_price: member.gas_price,
                minimum_gas_price: request.submission.minimum_gas_price,
            })?
            .status
        };
        let accepted = verification == TransactionManagerVerifyTransactionStatus::Accepted;
        let report = TransactionPacketIngressReport {
            submission: PublicTransactionSubmissionReport {
                transaction_hash: hash,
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
        Ok((report, member))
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
        let mut previous =
            std::mem::take(&mut *self.sync_payloads.lock().unwrap_or_else(|e| e.into_inner()));
        let transactions = if requests.len() == 0 {
            Vec::new()
        } else {
            observe_dag_ingress(
                trace,
                DagIngressStage::SyncTransactionValidation,
                || {
                    let mut transactions = Vec::with_capacity(requests.len());
                    for transaction in requests {
                        let (report, member) = self.validate_dag_sync_transaction(
                            transaction,
                            &mut previous,
                            transactions.len(),
                        )?;
                        payloads.insert(member);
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
        drop(previous);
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
        for block in block_requests {
            let selected = observe_dag_ingress(
                trace,
                DagIngressStage::SyncTransactionSelection,
                || Ok(payloads.select(&crate::dag::dag_block_transaction_hashes(&block.block_rlp)?)),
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
        if accepted && payloads.can_retain() {
            *self.sync_payloads.lock().unwrap_or_else(|e| e.into_inner()) = payloads;
        }
        Ok(DagSyncIngressReport {
            transactions,
            blocks,
            accepted,
        })
    }
}

/// Only immutable signed-envelope facts can cross a packet boundary.
pub(super) struct SyncMember {
    pub(super) decoded: DecodedDagTransaction,
    gas_price: U256,
    chain_id: u64,
    intrinsic_gas_covered: bool,
    signature_valid: bool,
    buffer_bytes: usize,
}

impl SyncMember {
    pub(super) fn from_envelope(envelope: LegacyTransactionEnvelope) -> Self {
        Self {
            gas_price: envelope.gas_price,
            chain_id: envelope.chain_id,
            intrinsic_gas_covered: envelope.intrinsic_gas_covered,
            signature_valid: envelope.signature_valid,
            buffer_bytes: envelope.rlp.capacity(),
            decoded: DecodedDagTransaction::from_envelope(envelope),
        }
    }
}

/// The first attachment for each hash supplies all blocks in the packet.
/// Reuse at most one packet per ingress owner, separate from live admission.
#[derive(Default)]
pub(super) struct SyncPayloads {
    positions: HashMap<H256, usize>,
    members: Vec<Option<SyncMember>>,
}

impl SyncPayloads {
    pub(super) const MAX_MEMBERS: usize = 4_608;
    pub(super) const MAX_BUFFERS: usize = 1024 * 1024;

    pub(super) fn new(count: usize) -> Self {
        let capacity = count.min(Self::MAX_MEMBERS);
        Self {
            positions: HashMap::with_capacity(capacity),
            members: Vec::with_capacity(capacity),
        }
    }

    pub(super) fn insert(&mut self, member: SyncMember) {
        self.positions
            .entry(member.decoded.hash())
            .or_insert_with(|| {
                self.members.push(Some(member));
                self.members.len() - 1
            });
    }

    pub(super) fn can_retain(&self) -> bool {
        !self.members.is_empty()
            && self.members.capacity() <= Self::MAX_MEMBERS
            && self.members.iter().flatten().all(|m| m.signature_valid)
            && self
                .members
                .iter()
                .flatten()
                .map(|m| m.buffer_bytes)
                .sum::<usize>()
                <= Self::MAX_BUFFERS
    }

    pub(super) fn take_match(&mut self, position: usize, bytes: &[u8]) -> Option<SyncMember> {
        if self.members.is_empty() || bytes.len() > Self::MAX_BUFFERS {
            return None;
        }
        // Replies in first-seen order need no hash lookup. Reordered
        // members must still match the exact signed bytes after lookup.
        if let Some(slot) = self.members.get_mut(position)
            && slot
                .as_ref()
                .is_some_and(|m| m.decoded.transaction_rlp() == bytes)
        {
            return slot.take();
        }
        let index = *self.positions.get(&rustaxa_types::keccak256(bytes))?;
        let slot = &mut self.members[index];
        if slot.as_ref()?.decoded.transaction_rlp() == bytes {
            slot.take()
        } else {
            None
        }
    }

    pub(super) fn select(&self, hashes: &[H256]) -> HashMap<H256, DecodedDagTransaction> {
        let mut selected = HashMap::with_capacity(hashes.len().min(self.positions.len()));
        for hash in hashes {
            if let Some(&index) = self.positions.get(hash)
                && let Some(member) = &self.members[index]
            {
                selected
                    .entry(*hash)
                    .or_insert_with(|| member.decoded.clone());
            }
        }
        selected
    }
}
