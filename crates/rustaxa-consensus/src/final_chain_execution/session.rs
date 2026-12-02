//! Creates, advances, aborts, or commits an execution session.

use super::*;

/// Creates a FinalChain execution session after decoding PBFT metadata and
/// classifying the transaction set.
///
/// Invalid PBFT RLP or unsupported native-only EVM transactions are represented
/// as rejected sessions instead of panicking. Native-supported transactions are
/// ready for an immediate Rust commit step.
pub fn create_final_chain_execution_session(
    request: FinalChainExecutionRequest,
) -> FinalChainExecutionSession {
    match rustaxa_types::PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(
        &request.pbft_block_rlp,
    ))
    .context("decode signed PBFT block metadata")
    {
        Ok(metadata) => FinalChainExecutionSession::new(request, metadata),
        Err(error) => FinalChainExecutionSession::rejected(
            request,
            rustaxa_types::PbftBlockMetadata {
                author: Default::default(),
                period: 0u64,
                timestamp: 0,
                extra_data: Vec::new(),
            },
            FinalChainBlockNumber::GENESIS,
            format!("FINAL_CHAIN_EXECUTION_INVALID_PBFT: {error:#}"),
        ),
    }
}

/// Aborts a FinalChain execution session without touching storage.
///
/// Aborted sessions always report a terminal complete action and reject future
/// commits through `commit_final_chain_execution_session`.
pub fn abort_final_chain_execution_session(
    mut session: FinalChainExecutionSession,
) -> FinalChainExecutionSession {
    session.status = FINAL_CHAIN_EXECUTION_STATUS_ABORTED;
    session.error_code = "FINAL_CHAIN_EXECUTION_ABORTED".to_string();
    session
}

/// Returns the next action that the owner must perform for the session.
///
/// Native-only requests produce a `COMMIT_NATIVE` action. External-EVM-capable
/// requests first ask the retained executor for system transactions, even when
/// the regular transaction list is empty. An empty report with no arbitrary EVM
/// work returns to native commit; a system transaction or arbitrary EVM call
/// produces `EXECUTE_EXTERNAL_EVM` only in the external-EVM mode.
pub fn final_chain_execution_session_next(
    session: &mut FinalChainExecutionSession,
) -> FinalChainExecutionStep {
    match session.status {
        FINAL_CHAIN_EXECUTION_STATUS_REJECTED | FINAL_CHAIN_EXECUTION_STATUS_ABORTED => {
            FinalChainExecutionStep {
                status: session.status,
                action: FINAL_CHAIN_EXECUTION_ACTION_REJECT,
                period: session.block_number,
                error_code: session.error_code.clone(),
                ..Default::default()
            }
        }
        FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM => FinalChainExecutionStep {
            status: session.status,
            action: FINAL_CHAIN_EXECUTION_ACTION_EXECUTE_EXTERNAL_EVM,
            period: session.block_number,
            external_evm_transaction_count: session
                .evm_request
                .as_ref()
                .map(|request| count_external_evm_transactions(&request.transactions))
                .unwrap_or_default(),
            evm_request: session.evm_request.clone().unwrap_or_default(),
            error_code: session.error_code.clone(),
            ..Default::default()
        },
        FINAL_CHAIN_EXECUTION_STATUS_WAITING_SYSTEM_TRANSACTIONS => FinalChainExecutionStep {
            status: session.status,
            action: FINAL_CHAIN_EXECUTION_ACTION_PROVIDE_SYSTEM_TRANSACTIONS,
            period: session.block_number,
            external_evm_transaction_count: count_external_evm_transactions(
                &classify_ordered_execution_transactions(&session.request.transactions)
                    .expect("session constructor validates transaction positions"),
            ),
            system_transaction_request: session
                .system_transaction_request
                .clone()
                .unwrap_or_default(),
            error_code: session.error_code.clone(),
            ..Default::default()
        },
        FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_REWARDS => FinalChainExecutionStep {
            status: session.status,
            action: FINAL_CHAIN_EXECUTION_ACTION_DISTRIBUTE_EXTERNAL_EVM_REWARDS,
            period: session.block_number,
            evm_rewards_request: session.rewards_request.clone().unwrap_or_default(),
            error_code: session.error_code.clone(),
            ..Default::default()
        },
        FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_PUBLICATION => FinalChainExecutionStep {
            status: session.status,
            action: FINAL_CHAIN_EXECUTION_ACTION_PLAN_EXTERNAL_EVM_PUBLICATION,
            period: session.block_number,
            error_code: session.error_code.clone(),
            ..Default::default()
        },
        FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_LIFECYCLE => FinalChainExecutionStep {
            status: session.status,
            action: FINAL_CHAIN_EXECUTION_ACTION_REQUEST_EXTERNAL_EVM_STATE_COMMIT,
            period: session.block_number,
            error_code: session.error_code.clone(),
            ..Default::default()
        },
        FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_STATE_COMMIT => FinalChainExecutionStep {
            status: session.status,
            action: FINAL_CHAIN_EXECUTION_ACTION_REPORT_EXTERNAL_EVM_LIFECYCLE,
            period: session.block_number,
            error_code: session.error_code.clone(),
            ..Default::default()
        },
        FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_STORAGE_PUBLICATION => {
            FinalChainExecutionStep {
                status: session.status,
                action: FINAL_CHAIN_EXECUTION_ACTION_PUBLISH_EXTERNAL_EVM_STORAGE,
                period: session.block_number,
                error_code: session.error_code.clone(),
                ..Default::default()
            }
        }
        FINAL_CHAIN_EXECUTION_STATUS_COMPLETE => FinalChainExecutionStep {
            status: FINAL_CHAIN_EXECUTION_STATUS_COMPLETE,
            action: FINAL_CHAIN_EXECUTION_ACTION_COMPLETE,
            period: session.block_number,
            ..Default::default()
        },
        _ => {
            if let Some(system_request) = session.system_transaction_request.clone() {
                session.status = FINAL_CHAIN_EXECUTION_STATUS_WAITING_SYSTEM_TRANSACTIONS;
                let external_evm_transaction_count = count_external_evm_transactions(
                    &classify_ordered_execution_transactions(&session.request.transactions)
                        .expect("session constructor validates transaction positions"),
                );
                FinalChainExecutionStep {
                    status: session.status,
                    action: FINAL_CHAIN_EXECUTION_ACTION_PROVIDE_SYSTEM_TRANSACTIONS,
                    period: session.block_number,
                    external_evm_transaction_count,
                    system_transaction_request: system_request,
                    error_code: String::new(),
                    ..Default::default()
                }
            } else if let Some(evm_request) = session.evm_request.clone() {
                session.status = FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM;
                let external_evm_transaction_count =
                    count_external_evm_transactions(&evm_request.transactions);
                FinalChainExecutionStep {
                    status: session.status,
                    action: FINAL_CHAIN_EXECUTION_ACTION_EXECUTE_EXTERNAL_EVM,
                    period: session.block_number,
                    external_evm_transaction_count,
                    evm_request,
                    error_code: String::new(),
                    ..Default::default()
                }
            } else {
                FinalChainExecutionStep {
                    status: FINAL_CHAIN_EXECUTION_STATUS_READY,
                    action: FINAL_CHAIN_EXECUTION_ACTION_COMMIT_NATIVE,
                    period: session.block_number,
                    external_evm_transaction_count: 0,
                    evm_request: FinalChainEvmExecutionRequest::default(),
                    error_code: String::new(),
                    ..Default::default()
                }
            }
        }
    }
}

/// Commits a completed native FinalChain execution session.
///
/// Only explicit native-reference sessions whose next step is `COMMIT_NATIVE`
/// use this path. Production external-enabled sessions publish only after the
/// concrete lifecycle and durable-marker protocol succeeds.
pub fn commit_final_chain_execution_session(
    final_chain: &FinalChain,
    mut session: FinalChainExecutionSession,
) -> Result<FinalChainExecutionCommitReport, anyhow::Error> {
    let step = final_chain_execution_session_next(&mut session);
    if step.action != FINAL_CHAIN_EXECUTION_ACTION_COMMIT_NATIVE {
        return Ok(FinalChainExecutionCommitReport {
            status: FINAL_CHAIN_EXECUTION_STATUS_REJECTED,
            period: session.block_number,
            error_code: if step.error_code.is_empty() {
                "FINAL_CHAIN_EXECUTION_NOT_NATIVE_COMMIT".to_string()
            } else {
                step.error_code
            },
            ..Default::default()
        });
    }

    let FinalChainExecutionRequest {
        pbft_block_rlp,
        transactions,
        finalized_dag_blocks,
        blocks_per_year,
        cert_votes,
        ..
    } = session.request;
    let executed_dag_blocks = finalized_dag_blocks.len() as u64;
    let executed_transactions = transactions.len() as u64;
    let (block_header_rlp, receipts) = final_chain.finalize_block_with_rewards_facts_at(
        pbft_block_rlp,
        transactions,
        finalized_dag_blocks,
        blocks_per_year,
        cert_votes,
        session.block_number,
    )?;
    Ok(FinalChainExecutionCommitReport {
        status: FINAL_CHAIN_EXECUTION_STATUS_COMPLETE,
        period: session.block_number,
        block_header_rlp,
        receipts,
        gas_used: FinalChainGas::ZERO,
        executed_dag_blocks,
        executed_transactions,
        error_code: String::new(),
    })
}

impl FinalChainExecutionSession {
    pub(super) fn new(
        request: FinalChainExecutionRequest,
        metadata: rustaxa_types::PbftBlockMetadata,
    ) -> Self {
        let regular_transaction_count = request.transactions.len();
        let block_number = FinalChainBlockNumber::new(metadata.period);
        Self::new_with_regular_transaction_count(
            request,
            metadata,
            block_number,
            regular_transaction_count,
        )
    }

    pub(super) fn new_with_regular_transaction_count(
        request: FinalChainExecutionRequest,
        metadata: rustaxa_types::PbftBlockMetadata,
        block_number: FinalChainBlockNumber,
        regular_transaction_count: usize,
    ) -> Self {
        if let Err(error_code) = validate_regular_transaction_count(regular_transaction_count) {
            return Self::rejected(request, metadata, block_number, error_code.to_string());
        }
        let ordered_transactions = classify_ordered_execution_transactions(&request.transactions)
            .expect("regular transaction count was validated");
        let external_evm_transaction_count = count_external_evm_transactions(&ordered_transactions);
        if external_evm_transaction_count == 0
            && request.mode != FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED
        {
            return Self {
                request,
                metadata,
                block_number,
                evm_request: None,
                status: FINAL_CHAIN_EXECUTION_STATUS_READY,
                system_transaction_request: None,
                system_transactions: Vec::new(),
                report: None,
                rewards_request: None,
                prepared_rewards_stats_plan: None,
                external_evm_commit_plan: None,
                external_evm_publication_plan: None,
                external_evm_state_commit_intent: None,
                external_evm_commit_decision: None,
                prepared_reward_scheduler_successor: None,
                reward_scheduler_publication_binding: None,
                error_code: String::new(),
            };
        }
        if request.mode != FINAL_CHAIN_EXECUTION_MODE_EXTERNAL_EVM_ALLOWED {
            return Self::rejected(
                request,
                metadata,
                block_number,
                "FINAL_CHAIN_EXECUTION_REQUIRES_EXTERNAL_EVM".to_string(),
            );
        }
        let system_transaction_request = FinalChainSystemTransactionRequest {
            request_id: system_transaction_request_id(
                block_number,
                &metadata,
                request.block_gas_limit,
                &ordered_transactions,
            ),
            period: block_number,
            regular_transaction_count: ordered_transactions.len() as u64,
        };
        Self {
            request,
            metadata,
            block_number,
            evm_request: None,
            status: FINAL_CHAIN_EXECUTION_STATUS_READY,
            system_transaction_request: Some(system_transaction_request),
            system_transactions: Vec::new(),
            report: None,
            rewards_request: None,
            prepared_rewards_stats_plan: None,
            external_evm_commit_plan: None,
            external_evm_publication_plan: None,
            external_evm_state_commit_intent: None,
            external_evm_commit_decision: None,
            prepared_reward_scheduler_successor: None,
            reward_scheduler_publication_binding: None,
            error_code: String::new(),
        }
    }

    fn rejected(
        request: FinalChainExecutionRequest,
        metadata: rustaxa_types::PbftBlockMetadata,
        block_number: FinalChainBlockNumber,
        error_code: String,
    ) -> Self {
        Self {
            request,
            metadata,
            block_number,
            evm_request: None,
            status: FINAL_CHAIN_EXECUTION_STATUS_REJECTED,
            system_transaction_request: None,
            system_transactions: Vec::new(),
            report: None,
            rewards_request: None,
            prepared_rewards_stats_plan: None,
            external_evm_commit_plan: None,
            external_evm_publication_plan: None,
            external_evm_state_commit_intent: None,
            external_evm_commit_decision: None,
            prepared_reward_scheduler_successor: None,
            reward_scheduler_publication_binding: None,
            error_code,
        }
    }
}
