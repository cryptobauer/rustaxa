//! Resolves, verifies, and publishes an ingress DAG block and its transactions.

mod crypto_trace;
mod gas;
mod payloads;
mod publication;
mod publication_nonces;

use std::borrow::Cow;
use std::collections::HashMap;
use std::time::Instant;

use rustaxa_types::validator_signals::{Event, capture_enabled, record};

use crate::dag_transaction_service::DecodedDagTransaction;
use crypto_trace::observe_crypto;

use super::*;

pub(super) use payloads::{plan_dag_verification_gas, resolve_dag_block_transaction_payloads};

struct DagPublicationTransactions<'a> {
    payloads: Vec<DagAddBlockTransactionPayload>,
    decoded: Vec<Cow<'a, DecodedDagTransaction>>,
}

impl ConsensusIngressService {
    /// Verifies and publishes one canonical DAG block through native services.
    pub fn ingest_dag_block_packet<E: ConsensusExecutionPort>(
        &self,
        request: DagBlockIngressRequest,
        execution: &E,
    ) -> Result<DagBlockIngressReport> {
        self.ingest_dag_block_packet_observed(request, execution, &mut None, None)
    }

    /// The optional hash output preserves peer attachment order and duplicates.
    pub(crate) fn ingest_dag_block_packet_observed<E: ConsensusExecutionPort>(
        &self,
        request: DagBlockIngressRequest,
        execution: &E,
        trace: &mut Option<&mut dyn DagIngressTrace>,
        attachment_hashes: Option<&mut Vec<H256>>,
    ) -> Result<DagBlockIngressReport> {
        self.ingest_dag_block_with_payloads(request, execution, trace, attachment_hashes, None)
    }

    pub(super) fn ingest_dag_block_with_payloads<E: ConsensusExecutionPort>(
        &self,
        request: DagBlockIngressRequest,
        execution: &E,
        trace: &mut Option<&mut dyn DagIngressTrace>,
        attachment_hashes: Option<&mut Vec<H256>>,
        selected: Option<HashMap<H256, DecodedDagTransaction>>,
    ) -> Result<DagBlockIngressReport> {
        let result = self.admit_dag_block(request, execution, trace, attachment_hashes, selected);
        use rustaxa_types::validator_signals::consensus::DAG_ADMISSION;
        DAG_ADMISSION.increment(dag_admission_outcome(&result));
        result
    }

    fn admit_dag_block<E: ConsensusExecutionPort>(
        &self,
        request: DagBlockIngressRequest,
        execution: &E,
        trace: &mut Option<&mut dyn DagIngressTrace>,
        mut attachment_hashes: Option<&mut Vec<H256>>,
        selected: Option<HashMap<H256, DecodedDagTransaction>>,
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
                if let Some(selected) = selected {
                    return Ok((block, block_hash, selected));
                }
                let supplied_payloads = request
                    .transaction_rlps
                    .iter()
                    .map(|bytes| {
                        let transaction = DecodedDagTransaction::decode(bytes)?;
                        let hash = transaction.hash();
                        if let Some(hashes) = attachment_hashes.as_mut() {
                            hashes.push(hash);
                        }
                        Ok((hash, transaction))
                    })
                    .collect::<Result<HashMap<_, _>>>()?;
                Ok((block, block_hash, supplied_payloads))
            },
            |_| DagIngressDecision::Decoded,
        )?;
        if let Some(trace) = trace.as_mut() {
            trace.observe_block(block_hash, &block.transactions);
        }
        let sample = capture_enabled() && block_hash.0[0] < 16;
        let block_started = sample.then(Instant::now);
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
                missing_dag_references: self.missing_dag_references(&block, initial.reject_code),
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
                        .collect::<HashMap<_, _>>();
                    let resolved_transactions = resolve_dag_block_transaction_payloads(
                        &block.transactions,
                        &supplied_payloads,
                        &native_payloads,
                    );
                    if sample || trace.is_some() {
                        let attached = resolved_transactions
                            .iter()
                            .filter(|payload| supplied_payloads.contains_key(&payload.hash))
                            .count();
                        let native = resolved_transactions.len() - attached;
                        if let Some(trace) = trace.as_mut() {
                            trace.observe_transaction_resolution(views.len(), attached, native);
                        }
                        if sample {
                            record(|| {
                                Event::new("dag", "ingress_transaction_resolution")
                                    .digest("dag_block", block_hash.0)
                                    .number("attached_members", attached as u64)
                                    .number("native_members", native as u64)
                            });
                        }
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
            let mut transactions = DagPublicationTransactions {
                payloads: resolved_transactions,
                decoded: Vec::new(),
            };
            let mut author = None;
            if !step.complete {
                (step, author) = observe_dag_ingress_with_trace(
                    trace,
                    DagIngressStage::ProposerAuthorization,
                    |trace| {
                        let observed = sample || trace.is_some();
                        let mut observer = |started, elapsed, passed| {
                            observe_crypto(
                                trace,
                                sample,
                                block_hash,
                                DagIngressCryptoStage::SignatureRecovery,
                                started,
                                elapsed,
                                passed,
                            );
                        };
                        self.dag_transaction
                            .verify_block_authorization_and_sender_observed(
                                &self.final_chain,
                                observed.then_some(&mut observer as _),
                            )
                    },
                    |(step, _)| verifier_decision(step),
                )?;
            }
            if !step.complete {
                step = observe_dag_ingress_with_trace(
                    trace,
                    DagIngressStage::VdfVerification,
                    |trace| {
                        let period_hash = self
                            .dag_transaction
                            .dag_period_block_hash(step.proposal_period)?;
                        if !period_hash.found {
                            bail!("DAG_BLOCK_INGRESS_PROPOSAL_PERIOD_HASH_MISSING");
                        }
                        use rustaxa_vdf::sortition::SortitionVerificationStage;
                        let started = sample.then(Instant::now);
                        let observed = sample || trace.is_some();
                        let mut observer = |stage, started, elapsed, passed| {
                            let stage = match stage {
                                SortitionVerificationStage::Vrf => {
                                    DagIngressCryptoStage::VrfVerification
                                }
                                SortitionVerificationStage::Vdf => {
                                    DagIngressCryptoStage::VdfVerification
                                }
                            };
                            observe_crypto(
                                trace, sample, block_hash, stage, started, elapsed, passed,
                            );
                        };
                        let mut cache_hit = None;
                        let result = self.dag_transaction.verify_block_vdf_observed(
                            DagVerifyBlockVdfRequest {
                                cursor_id: step.cursor_id,
                                block_rlp: request.block_rlp.clone(),
                                block_level: block.level,
                                proposal_period_hash: period_hash.hash,
                            },
                            |reused| {
                                cache_hit = Some((reused, started.map(|start| start.elapsed())))
                            },
                            observed.then_some(&mut observer as _),
                        );
                        if let Some((reused, elapsed)) = cache_hit {
                            if let Some(trace) = trace.as_mut() {
                                trace.observe_proof_cache(reused);
                            }
                            if let Some(elapsed) = elapsed {
                                record(|| {
                                    Event::new("dag", "ingress_sortition")
                                        .sampled()
                                        .digest("dag_block", block_hash.0)
                                        .label("proof_cache", if reused { "hit" } else { "miss" })
                                        .number("elapsed_ns", elapsed.as_nanos() as u64)
                                });
                            }
                        }
                        result
                    },
                    verifier_decision,
                )?;
            }
            if !step.complete {
                step = observe_dag_ingress_with_trace(
                    trace,
                    DagIngressStage::GasChecks,
                    |trace| {
                        let plan = plan_dag_verification_gas(
                            &transactions.payloads,
                            &supplied_payloads,
                            |bytes| {
                                let cached = self.transaction_verification_cache.lookup(bytes);
                                if let Some(trace) = trace.as_mut() {
                                    trace.observe_native_transaction_decode(cached.is_some());
                                }
                                match cached {
                                    Some(envelope) => {
                                        Ok(DecodedDagTransaction::from_envelope(envelope))
                                    }
                                    None => DecodedDagTransaction::decode(bytes),
                                }
                            },
                        )?;
                        transactions.decoded = plan.decoded_transactions;
                        self.verify_dag_ingress_gas(
                            &operation,
                            execution,
                            &step,
                            block_hash,
                            block.gas_estimation,
                            (plan.direct_gas, plan.estimate_requests),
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
                    missing_dag_references: self.missing_dag_references(&block, step.reject_code),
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
                        transactions,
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
        if let Some(started) = block_started {
            record(|| {
                Event::new("dag", "ingress_complete")
                    .digest("dag_block", block_hash.0)
                    .label(
                        "outcome",
                        [
                            "fresh",
                            "duplicate",
                            "missing_dependency",
                            "invalid",
                            "handler_error",
                        ][dag_admission_outcome(&result)],
                    )
                    .number("elapsed_ns", started.elapsed().as_nanos() as u64)
            });
        }
        result
    }

    fn missing_dag_references(&self, block: &rustaxa_types::dag::DagBlock, code: u32) -> Vec<H256> {
        if code != crate::dag::DAG_VERIFY_REJECT_MISSING_TIP {
            return Vec::new();
        }
        std::iter::once(block.pivot)
            .chain(block.tips.iter().copied())
            .filter(|&hash| matches!(self.dag_transaction.dag_is_block_known(hash), Ok(false)))
            .collect()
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
}

fn verifier_decision(step: &crate::dag_service::DagVerifyBlockSessionStep) -> DagIngressDecision {
    if step.reject_code == 0 {
        DagIngressDecision::Passed
    } else {
        DagIngressDecision::Rejected
    }
}

fn dag_admission_outcome(result: &Result<DagBlockIngressReport>) -> usize {
    use crate::dag::{DAG_VERIFY_REJECT_MISSING_TIP, DAG_VERIFY_REJECT_MISSING_TRANSACTION};
    match result {
        Ok(report) if report.duplicate => 1,
        Ok(report) if report.accepted => 0,
        Ok(report)
            if matches!(
                report.reject_code,
                DAG_VERIFY_REJECT_MISSING_TIP | DAG_VERIFY_REJECT_MISSING_TRANSACTION
            ) =>
        {
            2
        }
        Ok(_) => 3,
        Err(_) => 4,
    }
}
