//! Prepares and binds the concrete state commit request and intent.

use super::*;

/// Rust-validated request to commit externally staged EVM state.
///
/// C++ builds this after EVM execution, reward distribution, and Rust
/// publication planning, but before calling `StateAPI::transition_state_commit`.
/// Rust validates only immutable identity and root facts; it does not commit,
/// discard, or inspect staged EVM state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmStateCommitRequest {
    pub request_id: [u8; 32],
    pub state_api_epoch: u64,
    pub plan_id: [u8; 32],
    pub period: FinalChainBlockNumber,
    pub prior_state: FinalChainExternalEvmCommittedStateDescriptor,
    pub post_transaction_state_root: [u8; 32],
    pub post_rewards_state_root: [u8; 32],
    pub publication_block_hash: [u8; 32],
    pub concrete_marker_rlp: Vec<u8>,
    pub concrete_projection_rlp: Vec<u8>,
    pub concrete_projection_hash: [u8; 32],
    pub concrete_provenance_rlp: Vec<u8>,
}

/// Rust decision that an external EVM state commit is safe to attempt.
///
/// A ready intent is not permission to publish FinalChain storage. The executor
/// boundary must first report the actual staged-state lifecycle outcome with
/// the same facts, and only a committed report can produce a publish decision.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmStateCommitIntent {
    pub request_id: [u8; 32],
    pub state_api_epoch: u64,
    pub plan_id: [u8; 32],
    pub period: FinalChainBlockNumber,
    pub publication_block_hash: [u8; 32],
    pub prior_state: FinalChainExternalEvmCommittedStateDescriptor,
    pub post_transaction_state_root: [u8; 32],
    /// Exact root that the concrete state-db commit must make durable.
    pub post_rewards_state_root: [u8; 32],
    /// Compatibility alias for the marker codec while its durable version is
    /// upgraded to encode the complete lifecycle facts.
    pub expected_state_root: [u8; 32],
    pub concrete_marker_rlp: Vec<u8>,
    pub concrete_projection_rlp: Vec<u8>,
    pub concrete_projection_hash: [u8; 32],
    pub concrete_provenance_rlp: Vec<u8>,
    pub status: u8,
    pub error_code: String,
}

/// External EVM state-commit result reported by the executor boundary.
///
/// This is the narrow production boundary after Rust has already accepted a
/// [`FinalChainExternalEvmStateCommitIntent`]. The executor echoes the exact
/// identity and lifecycle roots plus the descriptor it observes after the
/// commit/discard attempt. Rust rejects missing or mismatched facts; a status
/// alone never authorizes publication or marker deletion.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmStateCommitResult {
    pub request_id: [u8; 32],
    pub state_api_epoch: u64,
    pub plan_id: [u8; 32],
    pub period: FinalChainBlockNumber,
    pub publication_block_hash: [u8; 32],
    pub prior_state: FinalChainExternalEvmCommittedStateDescriptor,
    pub post_transaction_state_root: [u8; 32],
    pub post_rewards_state_root: [u8; 32],
    pub concrete_marker_rlp: Vec<u8>,
    pub concrete_projection_rlp: Vec<u8>,
    pub concrete_projection_hash: [u8; 32],
    /// Provenance atomically committed by StateAPI with the descriptor.
    pub concrete_provenance_rlp: Vec<u8>,
    /// Descriptor observed after the commit/discard call. Committed outcomes
    /// require the planned period/root; discarded outcomes require the exact
    /// prior descriptor. `None` is always ambiguous and never publish-safe.
    pub committed_state: Option<FinalChainExternalEvmCommittedStateDescriptor>,
    pub status: u8,
    pub error_code: String,
}

/// Validates immutable external EVM staged-state facts before C++ commits state.
///
/// The returned ready intent allows the caller to invoke
/// `StateAPI::transition_state_commit`, but it is not publish-safe. Rust stores
/// the accepted intent and requires a later lifecycle report with the same
/// facts before returning a final `READY_TO_PUBLISH` decision.
pub fn final_chain_execution_session_request_external_evm_state_commit(
    session: &mut FinalChainExecutionSession,
    request: FinalChainExternalEvmStateCommitRequest,
) -> FinalChainExternalEvmStateCommitIntent {
    if session.status != FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_LIFECYCLE {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_STATE_COMMIT_UNEXPECTED".to_string();
        return rejected_external_evm_state_commit_intent(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    if let Err(error_code) =
        validate_external_evm_state_commit_facts(session, &request, "FINAL_CHAIN_EVM_STATE_COMMIT")
    {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = error_code;
        return rejected_external_evm_state_commit_intent(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }

    let intent = FinalChainExternalEvmStateCommitIntent {
        request_id: request.request_id,
        state_api_epoch: request.state_api_epoch,
        plan_id: request.plan_id,
        period: request.period,
        publication_block_hash: request.publication_block_hash,
        prior_state: request.prior_state,
        post_transaction_state_root: request.post_transaction_state_root,
        post_rewards_state_root: request.post_rewards_state_root,
        expected_state_root: request.post_rewards_state_root,
        concrete_marker_rlp: request.concrete_marker_rlp,
        concrete_projection_rlp: request.concrete_projection_rlp,
        concrete_projection_hash: request.concrete_projection_hash,
        concrete_provenance_rlp: request.concrete_provenance_rlp,
        status: FINAL_CHAIN_EVM_STATE_COMMIT_INTENT_READY_TO_COMMIT,
        error_code: String::new(),
    };
    session.external_evm_state_commit_intent = Some(intent.clone());
    session.status = FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_STATE_COMMIT;
    session.error_code.clear();
    intent
}

/// Prepares the external-EVM publication state-commit lane in one step.
///
/// The helper owns publication planning, optional rewards-stat/proposal-period plan
/// attachment, state-commit approval, and pending-publication marker persistence.
/// It returns the Rust state-commit intent that must be reported after the C++
/// side confirms `StateAPI::transition_state_commit()`.
pub fn final_chain_execution_session_prepare_external_evm_state_commit(
    final_chain: &FinalChain,
    session: &mut FinalChainExecutionSession,
    proposal_period_update: FinalChainProposalPeriodDagLevelUpdate,
) -> Result<FinalChainExternalEvmStateCommitIntent, anyhow::Error> {
    final_chain_execution_session_prepare_external_evm_state_commit_with_native_context(
        final_chain,
        session,
        proposal_period_update,
        None,
        None,
    )
}

/// Prepares the existing publication lane with invocation-time Rust context.
///
/// Context is optional only for legacy execution leaves. An opt-in staged native
/// adapter supplies it even for an empty invocation stream. Binding and semantic
/// validation complete before the existing durable publication intent is written;
/// the sidecar itself never becomes a second recovery or publication owner.
pub fn final_chain_execution_session_prepare_external_evm_state_commit_with_native_context(
    final_chain: &FinalChain,
    session: &mut FinalChainExecutionSession,
    proposal_period_update: FinalChainProposalPeriodDagLevelUpdate,
    native_context: Option<&crate::native_projection_context::FinalChainNativeProjectionContext>,
    expected_authority: Option<&crate::native_projection_context::FinalChainLifecycleAuthority>,
) -> Result<FinalChainExternalEvmStateCommitIntent, anyhow::Error> {
    final_chain_execution_session_prepare_external_evm_state_commit_with_delayed_view(
        final_chain,
        session,
        proposal_period_update,
        native_context,
        expected_authority,
        None,
    )
}

/// Prepares a context-bearing publication with independently retained delayed proof authority.
pub fn final_chain_execution_session_prepare_external_evm_state_commit_with_delayed_view(
    final_chain: &FinalChain,
    session: &mut FinalChainExecutionSession,
    proposal_period_update: FinalChainProposalPeriodDagLevelUpdate,
    native_context: Option<&crate::native_projection_context::FinalChainNativeProjectionContext>,
    expected_authority: Option<&crate::native_projection_context::FinalChainLifecycleAuthority>,
    delayed_view: Option<
        &std::rc::Rc<crate::native_session::frozen_eligibility::FrozenEligibility>,
    >,
) -> Result<FinalChainExternalEvmStateCommitIntent, anyhow::Error> {
    let prepared_rewards_stats_plan = session_external_evm_rewards_stats_plan(session)?.clone();
    let rewards_stats_update = final_chain
        .validate_external_evm_rewards_stats_plan(&prepared_rewards_stats_plan)
        .map_err(|error| anyhow::anyhow!("FINAL_CHAIN_EVM_REWARDS_STATS_STALE: {error:#}"))?;
    let publication_plan =
        final_chain_execution_session_plan_external_evm_publication(final_chain, session);
    if !publication_plan.error_code.is_empty() {
        return Err(anyhow::anyhow!(
            "FINAL_CHAIN_EVM_PUBLICATION_PLAN_PREPARE_FAILED: {}",
            publication_plan.error_code
        ));
    }

    let publication_plan = final_chain_execution_session_attach_external_evm_rewards_stats(
        session,
        rewards_stats_update,
    );
    if !publication_plan.error_code.is_empty() {
        return Err(anyhow::anyhow!(
            "FINAL_CHAIN_EVM_PUBLICATION_REWARDS_STATS_PREPARE_FAILED: {}",
            publication_plan.error_code
        ));
    }

    let publication_plan =
        final_chain_execution_session_attach_external_evm_proposal_period_dag_level(
            session,
            proposal_period_update,
        );
    if !publication_plan.error_code.is_empty() {
        return Err(anyhow::anyhow!(
            "FINAL_CHAIN_EVM_PROPOSAL_PERIOD_MAPPING_PREPARE_FAILED: {}",
            publication_plan.error_code
        ));
    }

    let evm_request = session
        .evm_request
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_CONCRETE_PROJECTION_WITHOUT_REQUEST"))?;
    let state_api_epoch = evm_request.state_api_epoch;
    let marker = decode_concrete_execution_marker(&evm_request.concrete_marker_rlp)
        .context("FINAL_CHAIN_CONCRETE_MARKER_INVALID")?;
    let projection = decode_concrete_state_projection(&publication_plan.concrete_projection_rlp)
        .context("FINAL_CHAIN_CONCRETE_PROJECTION_INVALID")?;
    ensure!(
        publication_plan.concrete_projection_hash
            == concrete_state_bytes_digest(&publication_plan.concrete_projection_rlp),
        "FINAL_CHAIN_CONCRETE_PROJECTION_HASH_MISMATCH"
    );
    ensure!(
        projection.identity == marker.identity
            && projection.generation == marker.generation
            && projection.plan_hash == marker.plan_hash
            && projection.prior_state == marker.prior_state
            && projection.post_transaction_state.period == marker.period
            && projection.post_transaction_state.root
                == commit_plan_post_transaction_root(session)?
            && projection.post_rewards_state.period == marker.period
            && projection.post_rewards_state.root == commit_plan_post_rewards_root(session)?,
        "FINAL_CHAIN_CONCRETE_PROJECTION_LINEAGE_MISMATCH"
    );
    ensure!(
        projection.transaction_effects.len() == evm_request.transactions.len(),
        "FINAL_CHAIN_CONCRETE_PROJECTION_TRANSACTION_COUNT_MISMATCH"
    );
    ensure!(
        projection
            .transaction_effects
            .last()
            .is_none_or(|effect| effect.intermediate_state == projection.post_transaction_state),
        "FINAL_CHAIN_CONCRETE_PROJECTION_FINAL_TRANSACTION_ROOT_MISMATCH"
    );
    let expected_rewards_input =
        encode_concrete_rewards_input(&prepared_rewards_stats_plan.distribution_stats);
    ensure!(
        projection.rewards_input == expected_rewards_input,
        "FINAL_CHAIN_CONCRETE_PROJECTION_REWARDS_INPUT_MISMATCH"
    );
    let reported_total_reward = session
        .external_evm_commit_plan
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_CONCRETE_PROJECTION_WITHOUT_COMMIT_PLAN"))?
        .total_reward
        .clone();
    match (native_context, expected_authority) {
        (None, None) => {}
        (Some(context), Some(authority)) => {
            let transactions = evm_request
                .transactions
                .iter()
                .map(|tx| (tx.position.as_u32(), tx.hash))
                .collect::<Vec<_>>();
            crate::native_projection_context::validate_lifecycle_authority(
                context,
                authority,
                evm_request.request_id,
                evm_request.state_api_epoch,
                publication_plan.concrete_projection_hash,
                &transactions,
            )?;
            context.validate_binding(evm_request.request_id, &projection)?;
        }
        _ => anyhow::bail!("FINAL_CHAIN_NATIVE_AUTHORITY_REQUIRED"),
    }
    let (dpos_snapshot_rlp, account_snapshot_rlp, scheduler_successor) = final_chain
        .external_evm_concrete_projection(
            crate::final_chain::FinalChainProjectionIdentity {
                request_id: evm_request.request_id,
                state_api_epoch,
                block_number: session.block_number,
                block_author: evm_request.block_author,
            },
            &evm_request.transactions,
            &projection,
            &prepared_rewards_stats_plan,
            &reported_total_reward,
            (native_context, delayed_view),
        )?;
    session.prepared_reward_scheduler_successor = Some(scheduler_successor);
    let concrete_provenance_rlp =
        encode_concrete_state_provenance(&FinalChainConcreteStateProvenance {
            identity: projection.identity,
            generation: projection.generation,
            plan_hash: projection.plan_hash,
            committed_state: projection.post_rewards_state,
            transactions_hash: marker.transactions_hash,
            rewards_hash: marker.rewards_hash,
            projection_hash: publication_plan.concrete_projection_hash,
            catalog_hash: projection.catalog_hash,
        });
    let publication_plan = session
        .external_evm_publication_plan
        .as_mut()
        .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_EVM_DPOS_PROJECTION_WITHOUT_PUBLICATION"))?;
    publication_plan.dpos_snapshot_rlp = dpos_snapshot_rlp;
    publication_plan.account_snapshot_rlp = account_snapshot_rlp;
    publication_plan.concrete_provenance_rlp = concrete_provenance_rlp.clone();
    publication_plan.plan_id = final_chain_external_evm_publication_plan_id(publication_plan);
    if let Some(commit_plan) = session.external_evm_commit_plan.as_mut() {
        commit_plan.concrete_provenance_rlp = concrete_provenance_rlp;
    }
    let publication_plan = publication_plan.clone();

    let state_commit_request_step = final_chain_execution_session_next(session);
    if state_commit_request_step.action
        != FINAL_CHAIN_EXECUTION_ACTION_REQUEST_EXTERNAL_EVM_STATE_COMMIT
    {
        return Err(anyhow::anyhow!(
            "FINAL_CHAIN_EVM_STATE_COMMIT_UNEXPECTED_AFTER_PUBLICATION_PLAN: {}",
            state_commit_request_step.action
        ));
    }

    let commit_plan = session
        .external_evm_commit_plan
        .clone()
        .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_EVM_STATE_COMMIT_WITHOUT_COMMIT_PLAN"))?;

    let state_commit_request = FinalChainExternalEvmStateCommitRequest {
        request_id: publication_plan.request_id,
        state_api_epoch,
        plan_id: publication_plan.plan_id,
        period: publication_plan.period,
        prior_state: commit_plan.prior_state,
        post_transaction_state_root: commit_plan.post_transaction_state_root,
        post_rewards_state_root: commit_plan.post_rewards_state_root,
        publication_block_hash: publication_plan.block_hash,
        concrete_marker_rlp: publication_plan.concrete_marker_rlp.clone(),
        concrete_projection_rlp: publication_plan.concrete_projection_rlp.clone(),
        concrete_projection_hash: publication_plan.concrete_projection_hash,
        concrete_provenance_rlp: publication_plan.concrete_provenance_rlp.clone(),
    };

    let intent = final_chain_execution_session_request_external_evm_state_commit(
        session,
        state_commit_request,
    );
    if intent.status != FINAL_CHAIN_EVM_STATE_COMMIT_INTENT_READY_TO_COMMIT {
        return Err(anyhow::anyhow!("{}", intent.error_code));
    }

    let pending_publication_report =
        final_chain_execution_session_persist_external_evm_pending_publication(
            final_chain,
            session,
        )?;
    if pending_publication_report.status != FINAL_CHAIN_EVM_PUBLICATION_STATUS_APPLIED
        || !pending_publication_report.error_code.is_empty()
    {
        return Err(anyhow::anyhow!(
            "FINAL_CHAIN_EVM_PENDING_PUBLICATION_PREPARE_FAILED: {}",
            pending_publication_report.error_code
        ));
    }

    Ok(intent)
}

fn rejected_external_evm_state_commit_intent(
    block_number: FinalChainBlockNumber,
    _metadata: &rustaxa_types::PbftBlockMetadata,
    error_code: String,
) -> FinalChainExternalEvmStateCommitIntent {
    FinalChainExternalEvmStateCommitIntent {
        period: block_number,
        status: FINAL_CHAIN_EVM_STATE_COMMIT_INTENT_REJECTED,
        error_code,
        ..Default::default()
    }
}
