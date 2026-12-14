//! Publishes verified DAG blocks and their transactions.

use super::*;

impl ConsensusIngressService {
    pub(super) fn publish_dag_ingress_block(
        &self,
        request: DagBlockIngressRequest,
        mut block: rustaxa_types::dag::DagBlock,
        block_hash: H256,
        author: Option<ethereum_types::H160>,
        transactions: DagPublicationTransactions<'_>,
        trace: &mut Option<&mut dyn DagIngressTrace>,
    ) -> Result<DagBlockIngressReport> {
        let prepared = observe_dag_ingress(
            trace,
            DagIngressStage::PublicationPrepare,
            || {
                self.dag_transaction
                    .prepare_add_block_with_decoded_transactions(
                        DagAddBlockPrepareRequest {
                            expected_hash: block_hash,
                            block_rlp: request.block_rlp.clone(),
                            validate_hash: true,
                            save: true,
                            proposed: request.proposed,
                            transactions: transactions.payloads,
                        },
                        &transactions.decoded,
                    )
            },
            |prepared| {
                if prepared.duplicate {
                    DagIngressDecision::Duplicate
                } else if prepared.accepted {
                    DagIngressDecision::Passed
                } else {
                    DagIngressDecision::Rejected
                }
            },
        )?;
        if prepared.cursor_id == 0 {
            if prepared.accepted
                && prepared.duplicate
                && !request.proposed
                && request.transaction_rlps.is_empty()
            {
                self.transaction_verification_cache
                    .dag
                    .remember(block_hash, transactions.decoded);
            }
            let reject_code = if prepared.expired {
                crate::dag::DAG_VERIFY_REJECT_EXPIRED_BLOCK
            } else if !prepared.accepted && !prepared.missing_references.is_empty() {
                crate::dag::DAG_VERIFY_REJECT_MISSING_TIP
            } else if !prepared.accepted {
                crate::dag::DAG_VERIFY_REJECT_ADD_BLOCK_METADATA
            } else {
                0
            };
            return Ok(DagBlockIngressReport {
                block_hash,
                block_level: block.level,
                accepted: prepared.accepted,
                duplicate: prepared.duplicate,
                reject_code,
                missing_dag_references: prepared.missing_references,
                observe_block: false,
                observation: None,
                gossip_block: false,
                block_rlp: request.block_rlp,
            });
        }
        let commit = (|| {
            let nonces = observe_dag_ingress_with_trace(
                trace,
                DagIngressStage::PublicationAccountNonces,
                |trace| {
                    self.load_operation_account_nonces(
                        prepared
                            .account_requests
                            .iter()
                            .map(|value| value.sender.0)
                            .collect(),
                        trace,
                    )
                },
                |_| DagIngressDecision::Passed,
            )?;
            observe_dag_ingress(
                trace,
                DagIngressStage::PublicationCommit,
                || {
                    self.dag_transaction
                        .complete_add_block(DagAddBlockCompletion {
                            cursor_id: prepared.cursor_id,
                            account_nonce_facts: nonces
                                .into_iter()
                                .enumerate()
                                .map(|(input_index, account_nonce)| DagAddBlockAccountNonceFact {
                                    input_index: input_index as u64,
                                    account_nonce,
                                })
                                .collect(),
                        })
                },
                |_| DagIngressDecision::Committed,
            )
        })();
        let commit = match commit {
            Ok(commit) => commit,
            Err(error) => {
                self.dag_transaction.abort_add_block(prepared.cursor_id)?;
                return Err(error);
            }
        };
        if commit.accepted && !request.proposed && request.transaction_rlps.is_empty() {
            self.transaction_verification_cache
                .dag
                .remember(block_hash, transactions.decoded);
        }
        let observation = author.filter(|_| commit.emit_verified).map(|author| {
            let omitted_tips = block
                .tips
                .len()
                .saturating_sub(DagBlockObservation::TIP_LIMIT);
            block.tips.truncate(DagBlockObservation::TIP_LIMIT);
            DagBlockObservation {
                hash: block_hash.0,
                level: block.level,
                author: author.0,
                pivot: block.pivot.0,
                tips: block.tips,
                omitted_tips,
                transaction_count: block.transactions.len(),
            }
        });
        Ok(DagBlockIngressReport {
            block_hash,
            block_level: block.level,
            accepted: commit.accepted,
            duplicate: false,
            reject_code: 0,
            missing_dag_references: Vec::new(),
            observe_block: commit.emit_verified,
            observation,
            gossip_block: commit.gossip,
            block_rlp: request.block_rlp,
        })
    }
}
