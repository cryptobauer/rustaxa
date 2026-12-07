//! Resolves, verifies, and publishes an ingress DAG block and its transactions.

mod gas;

use super::*;

impl ConsensusIngressService {
    /// Verifies and publishes one canonical DAG block through native services.
    ///
    /// Transactions carried by DAG sync must first enter the canonical
    /// transaction ingress operation. This call then resolves them from native
    /// queue/sidecar/storage state, owns signature/DPoS/VDF/gas verification,
    /// and atomically publishes the block and transaction persistence.
    pub fn ingest_dag_block_packet<E: ConsensusExecutionPort>(
        &self,
        request: DagBlockIngressRequest,
        execution: &E,
    ) -> Result<DagBlockIngressReport> {
        self.ingest_dag_block_packet_observed(request, execution, &mut None)
    }

    pub(crate) fn ingest_dag_block_packet_observed<E: ConsensusExecutionPort>(
        &self,
        request: DagBlockIngressRequest,
        execution: &E,
        trace: &mut Option<&mut dyn DagIngressTrace>,
    ) -> Result<DagBlockIngressReport> {
        let operation = self.composition.mutation()?;
        let (block, block_hash, supplied_payloads) = observe_dag_ingress(
            trace,
            DagIngressStage::BlockDecode,
            || {
                let block = rustaxa_types::dag::DagBlock::try_from(
                    rustaxa_types::codec::rlp::dag::DagBlockRlp::new(&request.block_rlp),
                )?;
                let block_hash = crate::dag::dag_manager_block_from_rlp(&request.block_rlp)?.hash;
                let supplied_payloads = request
                    .transaction_rlps
                    .iter()
                    .map(|bytes| {
                        LegacyTransactionEnvelope::decode(bytes)
                            .map(|value| (value.hash, bytes.clone()))
                    })
                    .collect::<Result<std::collections::HashMap<_, _>>>()?;
                Ok((block, block_hash, supplied_payloads))
            },
            |_| DagIngressDecision::Decoded,
        )?;
        if let Some(trace) = trace.as_mut() {
            trace.observe_block(block_hash, &block.transactions);
        }
        let initial = observe_dag_ingress(
            trace,
            DagIngressStage::Precheck,
            || {
                let supplied = supplied_payloads.keys().copied().collect::<Vec<_>>();
                self.dag_transaction
                    .begin_verify_block_session(DagVerifyBlockSessionInput {
                        block_hash: block_hash.0,
                        block_level: block.level,
                        pivot: block.pivot.0,
                        tips: block.tips.clone(),
                        block_transaction_hashes: block.transactions.clone(),
                        supplied_transaction_hashes: supplied.clone(),
                        block_rlp: request.block_rlp.clone(),
                    })?;
                self.dag_transaction.next_verify_block_session()
            },
            verifier_decision,
        )?;
        if initial.complete {
            return Ok(DagBlockIngressReport {
                block_hash,
                block_level: block.level,
                accepted: false,
                duplicate: false,
                reject_code: initial.reject_code,
                observe_block: false,
                observation: None,
                gossip_block: false,
                block_rlp: request.block_rlp,
            });
        }
        let result = (|| {
            let (mut step, resolved_transactions) = observe_dag_ingress_with_trace(
                trace,
                DagIngressStage::TransactionResolution,
                |trace| {
                    let transaction_query =
                        self.dag_transaction.prepare_verify_block_transactions()?;
                    let account_nonce_facts =
                        self.dag_verification_nonce_facts(&operation, &transaction_query)?;
                    let views = transaction_query.transactions;
                    let native_payloads = views
                        .iter()
                        .filter(|view| view.found && !view.tx_rlp.is_empty())
                        .map(|view| (H256::from(view.hash), view.tx_rlp.clone()))
                        .collect::<std::collections::HashMap<_, _>>();
                    let resolved_transactions = resolve_dag_block_transaction_payloads(
                        &block.transactions,
                        &supplied_payloads,
                        &native_payloads,
                    );
                    if let Some(trace) = trace.as_mut() {
                        let attached = resolved_transactions
                            .iter()
                            .filter(|payload| supplied_payloads.contains_key(&payload.hash))
                            .count();
                        trace.observe_transaction_resolution(
                            views.len(),
                            attached,
                            resolved_transactions.len() - attached,
                        );
                    }
                    let step = self.dag_transaction.complete_verify_block_transactions(
                        DagVerifyBlockTransactionCompletionReport {
                            cursor_id: transaction_query.cursor_id,
                            proposal_period: transaction_query.proposal_period,
                            account_nonce_facts,
                        },
                    )?;
                    Ok((step, resolved_transactions))
                },
                |(step, _)| verifier_decision(step),
            )?;
            let mut author = None;
            if !step.complete {
                (step, author) = observe_dag_ingress(
                    trace,
                    DagIngressStage::ProposerAuthorization,
                    || {
                        self.dag_transaction
                            .verify_block_authorization_and_sender(&self.final_chain)
                    },
                    |(step, _)| verifier_decision(step),
                )?;
            }
            if !step.complete {
                step = observe_dag_ingress(
                    trace,
                    DagIngressStage::VdfVerification,
                    || {
                        let period_hash = self
                            .dag_transaction
                            .dag_period_block_hash(step.proposal_period)?;
                        if !period_hash.found {
                            bail!("DAG_BLOCK_INGRESS_PROPOSAL_PERIOD_HASH_MISSING");
                        }
                        self.dag_transaction
                            .verify_block_vdf(DagVerifyBlockVdfRequest {
                                cursor_id: step.cursor_id,
                                block_rlp: request.block_rlp.clone(),
                                block_level: block.level,
                                proposal_period_hash: period_hash.hash,
                            })
                    },
                    verifier_decision,
                )?;
            }
            if !step.complete {
                step = observe_dag_ingress(
                    trace,
                    DagIngressStage::GasChecks,
                    || {
                        self.verify_dag_ingress_gas(
                            &operation,
                            execution,
                            &step,
                            block_hash,
                            block.gas_estimation,
                            &resolved_transactions,
                        )
                    },
                    verifier_decision,
                )?;
            }
            if step.reject_code != 0 {
                return Ok(DagBlockIngressReport {
                    block_hash,
                    block_level: block.level,
                    accepted: false,
                    duplicate: false,
                    reject_code: step.reject_code,
                    observe_block: false,
                    observation: None,
                    gossip_block: false,
                    block_rlp: request.block_rlp,
                });
            }
            observe_dag_ingress_with_trace(
                trace,
                DagIngressStage::DurablePublication,
                |trace| {
                    self.publish_dag_ingress_block(
                        request,
                        block,
                        block_hash,
                        author,
                        resolved_transactions,
                        trace,
                    )
                },
                |report| {
                    if report.duplicate {
                        DagIngressDecision::Duplicate
                    } else if report.accepted {
                        DagIngressDecision::Committed
                    } else {
                        DagIngressDecision::Rejected
                    }
                },
            )
        })();
        if result.is_err() {
            self.dag_transaction
                .abort_block_verification(initial.cursor_id, block_hash)?;
        }
        result
    }

    fn publish_dag_ingress_block(
        &self,
        request: DagBlockIngressRequest,
        mut block: rustaxa_types::dag::DagBlock,
        block_hash: H256,
        author: Option<ethereum_types::H160>,
        resolved_transactions: Vec<DagAddBlockTransactionPayload>,
        trace: &mut Option<&mut dyn DagIngressTrace>,
    ) -> Result<DagBlockIngressReport> {
        let prepared = observe_dag_ingress(
            trace,
            DagIngressStage::PublicationPrepare,
            || {
                self.dag_transaction
                    .prepare_add_block(DagAddBlockPrepareRequest {
                        expected_hash: block_hash,
                        block_rlp: request.block_rlp.clone(),
                        validate_hash: true,
                        save: true,
                        proposed: request.proposed,
                        transactions: resolved_transactions,
                    })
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
            observe_block: commit.emit_verified,
            observation,
            gossip_block: commit.gossip,
            block_rlp: request.block_rlp,
        })
    }

    fn dag_verification_nonce_facts(
        &self,
        operation: &production_application::ApplicationOperationScope<'_>,
        prepared: &crate::dag_transaction_service::DagVerifyBlockTransactionPreparation,
    ) -> Result<Vec<crate::transaction_service::TransactionServiceAccountNonceFact>> {
        use production_application::{ApplicationOperationScope, bounded_account_integer};
        use rustaxa_types::concrete_state::ConcreteRead;
        let ApplicationOperationScope::Mutation(source, mutation) = operation else {
            return Ok(Vec::new());
        };
        let mut senders = std::collections::BTreeSet::new();
        for view in &prepared.transactions {
            if let Some(sender) = view.finalized_storage_sender()? {
                senders.insert(sender);
            }
        }
        if senders.is_empty() {
            return Ok(Vec::new());
        }
        source
            .with_finalized_state_in_mutation(
                mutation,
                Some(prepared.proposal_period),
                |readers, identity| {
                    senders
                        .into_iter()
                        .map(|sender| {
                            let (account_found, account_nonce) = match readers
                                .account_at(identity, sender)?
                            {
                                ConcreteRead::Present(row) => (
                                    true,
                                    bounded_account_integer(&row.account.nonce.to_bytes())?
                                        .to_big_endian(),
                                ),
                                ConcreteRead::Absent | ConcreteRead::Tombstone => (false, [0; 32]),
                            };
                            Ok(
                                crate::transaction_service::TransactionServiceAccountNonceFact {
                                    sender,
                                    account_found,
                                    account_nonce,
                                },
                            )
                        })
                        .collect()
                },
            )?
            .context("PRODUCTION_DAG_NONCE_CHECKPOINT_UNAVAILABLE")
    }

    fn load_operation_account_nonces(
        &self,
        addresses: Vec<[u8; 20]>,
        trace: &mut Option<&mut dyn DagIngressTrace>,
    ) -> Result<Vec<U256>> {
        let _operation = self.composition.mutation()?;
        let block = self.final_chain.last_block_number_typed()?;
        if let production_application::ApplicationComposition::Production(source) =
            &self.composition
        {
            if let Some(trace) = trace.as_mut() {
                trace.observe_publication_account_requests(addresses.len(), addresses.len());
            }
            return source
                .account_records(block, &addresses)?
                .into_iter()
                .map(|record| {
                    let nonce = record
                        .map(|row| row.account.nonce.to_bytes())
                        .unwrap_or_default();
                    production_application::bounded_account_integer(&nonce)
                })
                .collect();
        }
        if let Some(trace) = trace.as_mut() {
            trace.observe_publication_account_requests(addresses.len(), 0);
        }
        addresses
            .into_iter()
            .map(|address| {
                Ok(self
                    .final_chain
                    .account_at_block(block, address)?
                    .map(|account| U256::from_big_endian(&account.nonce.to_bytes()))
                    .unwrap_or_default())
            })
            .collect()
    }
}

fn verifier_decision(step: &crate::dag_service::DagVerifyBlockSessionStep) -> DagIngressDecision {
    if step.reject_code == 0 {
        DagIngressDecision::Passed
    } else {
        DagIngressDecision::Rejected
    }
}

pub(super) fn resolve_dag_block_transaction_payloads(
    block_hashes: &[H256],
    supplied: &std::collections::HashMap<H256, Vec<u8>>,
    native: &std::collections::HashMap<H256, Vec<u8>>,
) -> Vec<DagAddBlockTransactionPayload> {
    block_hashes
        .iter()
        .filter_map(|hash| {
            supplied
                .get(hash)
                .or_else(|| native.get(hash))
                .map(|transaction_rlp| DagAddBlockTransactionPayload {
                    hash: *hash,
                    transaction_rlp: transaction_rlp.clone(),
                })
        })
        .collect()
}

/// Splits DAG verification gas work according to the legacy consensus rule.
///
/// Transactions whose declared gas is at most 200,000 contribute that exact
/// value. Only larger transactions cross the concrete-EVM estimation leaf.
/// The returned direct sum preserves checked arithmetic so malformed payloads
/// cannot wrap the consensus comparison.
pub(super) fn plan_dag_verification_gas(
    transactions: &[DagAddBlockTransactionPayload],
) -> Result<(u64, Vec<crate::DagGasEstimateInput>)> {
    const ESTIMATE_GAS_LIMIT: u64 = 200_000;
    let mut direct_gas = 0_u64;
    let mut estimates = Vec::new();
    for transaction in transactions {
        let envelope = LegacyTransactionEnvelope::decode(&transaction.transaction_rlp)
            .context("DAG_BLOCK_INGRESS_GAS_TRANSACTION_DECODE")?;
        if envelope.gas <= ESTIMATE_GAS_LIMIT {
            direct_gas = direct_gas
                .checked_add(envelope.gas)
                .context("DAG_BLOCK_INGRESS_GAS_OVERFLOW")?;
        } else {
            estimates.push(crate::DagGasEstimateInput {
                hash: transaction.hash.0,
                transaction_rlp: transaction.transaction_rlp.clone(),
            });
        }
    }
    Ok((direct_gas, estimates))
}
