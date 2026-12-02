//! Runs the FinalChain execution session through the application effect port.

use super::*;

/// Executes one complete FinalChain task behind the application root.
///
/// Rust owns session progression, system-transaction and reward planning,
/// report/receipt/root validation, durable pending-marker ordering, and atomic
/// FinalChain publication. The leaf owns only concrete EVM and state-db calls.
/// The function never exposes the private session transcript to C++.
pub fn execute_final_chain_application_task<E: FinalChainExecutionLeaf>(
    final_chain: &FinalChain,
    request: FinalChainExecutionRequest,
    proposal_period_update: FinalChainProposalPeriodDagLevelUpdate,
    is_pillar_block_period: bool,
    bridge_contract_address: [u8; 20],
    leaf: &E,
) -> Result<FinalChainApplicationExecutionReport, anyhow::Error> {
    let mut session = create_final_chain_execution_session(request);
    let expected_prior = final_chain.committed_state_descriptor()?;
    let expected_next = expected_prior
        .period
        .checked_next()
        .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_APPLICATION_PRIOR_PERIOD_OVERFLOW"))?;
    ensure!(
        session.block_number == expected_next,
        "FINAL_CHAIN_APPLICATION_NON_CONSECUTIVE_PERIOD: expected {}, requested {}",
        expected_next.as_u64(),
        session.block_number.as_u64()
    );
    let mut step = final_chain_execution_session_next(&mut session);

    if step.action == FINAL_CHAIN_EXECUTION_ACTION_COMMIT_NATIVE {
        let commit = commit_final_chain_execution_session(final_chain, session)?;
        return committed_application_report(final_chain, commit);
    }

    if step.action == FINAL_CHAIN_EXECUTION_ACTION_PROVIDE_SYSTEM_TRANSACTIONS {
        let system_request = &step.system_transaction_request;
        let request = FinalChainSystemTransactionFactsRequest {
            request_id: system_request.request_id,
            period: system_request.period,
            is_pillar_block_period,
            bridge_contract_address,
            block_gas_limit: session.request.block_gas_limit,
        };
        let facts =
            bind_system_transaction_facts(&request, leaf.load_system_transaction_facts(&request)?)?;
        let plan = plan_external_evm_system_transactions(facts)?;
        step = final_chain_execution_session_report_system_transactions(
            &mut session,
            FinalChainSystemTransactionReport {
                request_id: plan.request_id,
                period: plan.period,
                transactions: plan.transactions,
            },
        );
    }

    if step.action == FINAL_CHAIN_EXECUTION_ACTION_COMMIT_NATIVE {
        let commit = commit_final_chain_execution_session(final_chain, session)?;
        return committed_application_report(final_chain, commit);
    }

    if step.action != FINAL_CHAIN_EXECUTION_ACTION_EXECUTE_EXTERNAL_EVM {
        anyhow::bail!(
            "FINAL_CHAIN_APPLICATION_EXPECTED_EVM_EXECUTION: {}: {}",
            step.action,
            step.error_code
        );
    }
    let mut bound_evm_request =
        final_chain_execution_session_bind_external_evm_prior_state(&mut session, expected_prior)?;
    let concrete_chain_identity = final_chain.concrete_chain_identity()?;
    let preflight =
        leaf.load_committed_state_descriptor(&FinalChainExternalEvmPreflightRequest {
            request_id: bound_evm_request.request_id,
            next_period: session.block_number,
            expected_prior,
            concrete_chain_identity,
        })?;
    ensure!(
        preflight.succeeded,
        "FINAL_CHAIN_EXTERNAL_EVM_PREFLIGHT_FAILED: {}",
        preflight.error_code
    );
    ensure!(
        preflight.request_id == bound_evm_request.request_id,
        "FINAL_CHAIN_EXTERNAL_EVM_PREFLIGHT_REQUEST_ID_MISMATCH"
    );
    ensure!(
        preflight.state_api_epoch != 0,
        "FINAL_CHAIN_EXTERNAL_EVM_PREFLIGHT_STATE_API_EPOCH_MISSING"
    );
    ensure!(
        preflight.committed.period == expected_prior.period
            && preflight.committed.state_root == expected_prior.state_root,
        "FINAL_CHAIN_EXTERNAL_EVM_PRIOR_DESCRIPTOR_MISMATCH: expected period {} root {:02x?}, observed period {} root {:02x?}",
        expected_prior.period.as_u64(),
        expected_prior.state_root,
        preflight.committed.period.as_u64(),
        preflight.committed.state_root
    );
    let provenance = decode_concrete_state_provenance(&preflight.concrete_provenance_rlp)
        .context("FINAL_CHAIN_CONCRETE_PREFLIGHT_PROVENANCE_INVALID")?;
    final_chain.verify_or_initialize_concrete_state_pairing(provenance.identity)?;
    ensure!(
        provenance.committed_state.period == expected_prior.period.as_u64()
            && provenance.committed_state.root == expected_prior.state_root,
        "FINAL_CHAIN_CONCRETE_PREFLIGHT_PROVENANCE_DESCRIPTOR_MISMATCH"
    );
    ensure!(
        preflight.pending_concrete_marker_rlp.is_empty(),
        "FINAL_CHAIN_CONCRETE_PENDING_EXECUTION_REQUIRES_RECOVERY"
    );
    let transactions_hash = concrete_transactions_hash(&bound_evm_request.transactions);
    let rewards_hash = concrete_rewards_plan_hash(&session.request, &bound_evm_request);
    let concrete_plan_hash = concrete_execution_plan_hash(
        bound_evm_request.request_id,
        bound_evm_request.period,
        bound_evm_request.prior_state,
        transactions_hash,
        rewards_hash,
    );
    let marker = FinalChainConcreteExecutionMarker {
        identity: provenance.identity,
        generation: provenance
            .generation
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_CONCRETE_GENERATION_OVERFLOW"))?,
        plan_hash: concrete_plan_hash,
        period: bound_evm_request.period.as_u64(),
        prior_state: FinalChainConcreteState {
            period: expected_prior.period.as_u64(),
            root: expected_prior.state_root,
        },
        transactions_hash,
        rewards_hash,
    };
    bound_evm_request.concrete_marker_rlp = encode_concrete_execution_marker(&marker);
    bound_evm_request.state_api_epoch = preflight.state_api_epoch;
    bound_evm_request.concrete_plan_hash = concrete_plan_hash;
    bound_evm_request.transactions_hash = transactions_hash;
    bound_evm_request.rewards_hash = rewards_hash;
    session.evm_request = Some(bound_evm_request.clone());
    let execution_report = match leaf.execute_transactions(&bound_evm_request) {
        Ok(report) => report,
        Err(error) => {
            return Err(discard_concrete_after_failure(
                final_chain,
                leaf,
                &bound_evm_request,
                error,
            ));
        }
    };
    step = final_chain_execution_session_report_evm_with_final_chain(
        final_chain,
        &mut session,
        execution_report,
    );
    if step.action != FINAL_CHAIN_EXECUTION_ACTION_DISTRIBUTE_EXTERNAL_EVM_REWARDS {
        let error = anyhow::anyhow!(
            "FINAL_CHAIN_APPLICATION_EXPECTED_REWARDS: {}: {}",
            step.action,
            step.error_code
        );
        return Err(discard_concrete_after_failure(
            final_chain,
            leaf,
            &bound_evm_request,
            error,
        ));
    }
    let prepared_rewards_plan = match session_external_evm_rewards_stats_plan(&session) {
        Ok(plan) => plan.clone(),
        Err(error) => {
            return Err(discard_concrete_after_failure(
                final_chain,
                leaf,
                &bound_evm_request,
                error,
            ));
        }
    };
    let rewards_report = match leaf
        .distribute_rewards_with_native_plan(&step.evm_rewards_request, &prepared_rewards_plan)
    {
        Ok(report) => report,
        Err(error) => {
            return Err(discard_concrete_after_failure(
                final_chain,
                leaf,
                &bound_evm_request,
                error,
            ));
        }
    };
    let commit_plan =
        final_chain_execution_session_plan_external_evm_commit(&mut session, rewards_report);
    if !commit_plan.error_code.is_empty() {
        return Err(discard_concrete_after_failure(
            final_chain,
            leaf,
            &bound_evm_request,
            anyhow::anyhow!(
                "FINAL_CHAIN_APPLICATION_COMMIT_PLAN_REJECTED: {}",
                commit_plan.error_code
            ),
        ));
    }
    let native_authority = match leaf.native_lifecycle_authority(
        bound_evm_request.request_id,
        commit_plan.concrete_projection_hash,
    ) {
        Ok(authority) => authority,
        Err(error) => {
            return Err(discard_concrete_after_failure(
                final_chain,
                leaf,
                &bound_evm_request,
                error,
            ));
        }
    };
    let delayed_view = match leaf.native_delayed_view(
        bound_evm_request.request_id,
        commit_plan.concrete_projection_hash,
    ) {
        Ok(view) => view,
        Err(error) => {
            return Err(discard_concrete_after_failure(
                final_chain,
                leaf,
                &bound_evm_request,
                error,
            ));
        }
    };
    let native_context = match leaf.native_projection_context(
        bound_evm_request.request_id,
        commit_plan.concrete_projection_hash,
    ) {
        Ok(context) => context,
        Err(error) => {
            return Err(discard_concrete_after_failure(
                final_chain,
                leaf,
                &bound_evm_request,
                error,
            ));
        }
    };
    let intent =
        match final_chain_execution_session_prepare_external_evm_state_commit_with_delayed_view(
            final_chain,
            &mut session,
            proposal_period_update,
            native_context.as_ref(),
            native_authority.as_ref(),
            delayed_view.as_ref(),
        ) {
            Ok(intent) => intent,
            Err(error) => {
                return Err(discard_concrete_after_failure(
                    final_chain,
                    leaf,
                    &bound_evm_request,
                    error,
                ));
            }
        };
    if intent.status != FINAL_CHAIN_EVM_STATE_COMMIT_INTENT_READY_TO_COMMIT
        || !intent.error_code.is_empty()
    {
        return Err(discard_concrete_after_failure(
            final_chain,
            leaf,
            &bound_evm_request,
            anyhow::anyhow!(
                "FINAL_CHAIN_APPLICATION_STATE_COMMIT_NOT_READY: {}",
                intent.error_code
            ),
        ));
    }

    // The pending-publication marker is persisted by the preparation call
    // before this concrete state-db commit is attempted.
    let mut state_commit = match leaf.commit_staged_state(&intent) {
        Ok(result) => result,
        Err(error) => classify_ambiguous_concrete_commit(
            final_chain,
            leaf,
            &bound_evm_request,
            &intent,
            error,
        )?,
    };
    let commit_plan = session
        .external_evm_commit_plan
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_APPLICATION_COMMIT_PLAN_MISSING"))?;
    if state_commit.status != FINAL_CHAIN_EVM_LIFECYCLE_STATUS_COMMITTED
        || !state_commit.error_code.is_empty()
        || validate_external_evm_state_commit_result_facts(&intent, commit_plan, &state_commit)
            .is_err()
    {
        state_commit = classify_ambiguous_concrete_commit(
            final_chain,
            leaf,
            &bound_evm_request,
            &intent,
            anyhow::anyhow!(
                "FINAL_CHAIN_APPLICATION_STATE_COMMIT_REPORT_AMBIGUOUS: {}",
                state_commit.error_code
            ),
        )?;
    }
    let decision = final_chain_execution_session_report_external_evm_state_commit_result(
        &mut session,
        state_commit,
    )?;
    if decision.status != FINAL_CHAIN_EVM_COMMIT_DECISION_READY_TO_PUBLISH
        || !decision.error_code.is_empty()
    {
        let error = anyhow::anyhow!(
            "FINAL_CHAIN_APPLICATION_STATE_COMMIT_REJECTED: {}",
            decision.error_code
        );
        return Err(error);
    }
    let publication =
        final_chain_execution_session_publish_external_evm_publication(final_chain, &mut session)?;
    ensure!(
        matches!(
            publication.status,
            FINAL_CHAIN_EVM_PUBLICATION_STATUS_APPLIED
                | FINAL_CHAIN_EVM_PUBLICATION_STATUS_ALREADY_APPLIED
        ),
        "FINAL_CHAIN_APPLICATION_PUBLICATION_REJECTED: {}",
        publication.error_code
    );
    Ok(FinalChainApplicationExecutionReport {
        period: publication.period,
        block_hash: publication.block_hash,
        executed_dag_blocks: publication.executed_dag_block_count,
        executed_transactions: publication.executed_transaction_count,
        status: publication.status,
        error_code: publication.error_code,
    })
}
