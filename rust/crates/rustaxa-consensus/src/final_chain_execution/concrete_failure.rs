//! Checks native state epochs and classifies failed or ambiguous concrete commits.

use super::*;

pub(super) fn validate_state_api_epoch_observation(
    expected_state_api_epoch: u64,
    observed_state_api_epoch: u64,
) -> Result<(), anyhow::Error> {
    ensure!(
        expected_state_api_epoch != 0 && observed_state_api_epoch == expected_state_api_epoch,
        "FINAL_CHAIN_STATE_API_EPOCH_OBSERVATION_MISMATCH"
    );
    Ok(())
}

pub(super) fn validate_discard_epoch_transition(
    request: &FinalChainExternalEvmDiscardRequest,
    report: &FinalChainExternalEvmDiscardReport,
) -> Result<(), anyhow::Error> {
    ensure!(
        request.expected_state_api_epoch != 0
            && report.previous_state_api_epoch == request.expected_state_api_epoch
            && report.state_api_epoch != 0
            && report.state_api_epoch != report.previous_state_api_epoch,
        "FINAL_CHAIN_STATE_API_DISCARD_EPOCH_MISMATCH"
    );
    Ok(())
}

pub(super) fn validate_reopened_state_api_epoch(
    discard: &FinalChainExternalEvmDiscardReport,
    reopened: &FinalChainExternalEvmPreflightReport,
) -> Result<(), anyhow::Error> {
    ensure!(
        discard.state_api_epoch != 0 && reopened.state_api_epoch == discard.state_api_epoch,
        "FINAL_CHAIN_STATE_API_REOPEN_EPOCH_MISMATCH"
    );
    Ok(())
}

pub(super) fn discard_concrete_after_failure<E: FinalChainExecutionLeaf>(
    final_chain: &FinalChain,
    leaf: &E,
    request: &FinalChainEvmExecutionRequest,
    cause: anyhow::Error,
) -> anyhow::Error {
    let marker = match decode_concrete_execution_marker(&request.concrete_marker_rlp) {
        Ok(marker) => marker,
        Err(marker_error) => {
            return anyhow::anyhow!(
                "{cause:#}; FINAL_CHAIN_CONCRETE_DISCARD_MARKER_INVALID: {marker_error:#}"
            );
        }
    };
    let marker_hash = concrete_state_bytes_digest(&request.concrete_marker_rlp);
    let discard_request = FinalChainExternalEvmDiscardRequest {
        request_id: request.request_id,
        expected_state_api_epoch: request.state_api_epoch,
        period: request.period,
        concrete_marker_rlp: request.concrete_marker_rlp.clone(),
        marker_hash,
        prior_state: request.prior_state,
    };
    let discard = match leaf.discard_staged_state(&discard_request) {
        Ok(report) => report,
        Err(discard_error) => {
            return anyhow::anyhow!(
                "{cause:#}; FINAL_CHAIN_CONCRETE_DISCARD_FAILED: {discard_error:#}"
            );
        }
    };
    if let Err(epoch_error) = validate_discard_epoch_transition(&discard_request, &discard) {
        return anyhow::anyhow!("{cause:#}; {epoch_error:#}");
    }
    if !discard.succeeded
        || discard.request_id != discard_request.request_id
        || discard.period != discard_request.period
        || discard.concrete_marker_rlp != discard_request.concrete_marker_rlp
        || discard.marker_hash != marker_hash
        || discard.prior_state != request.prior_state
        || discard.committed_state != request.prior_state
    {
        return anyhow::anyhow!(
            "{cause:#}; FINAL_CHAIN_CONCRETE_DISCARD_REPORT_MISMATCH: {}",
            discard.error_code
        );
    }
    if let Err(reset_error) = final_chain.record_reward_scheduler_verified_discard(
        discard.previous_state_api_epoch,
        discard.state_api_epoch,
        discard.prior_state.period,
    ) {
        return anyhow::anyhow!(
            "{cause:#}; FINAL_CHAIN_REWARD_SCHEDULER_DISCARD_RESET_FAILED: {reset_error:#}"
        );
    }
    let reopened =
        match leaf.load_committed_state_descriptor(&FinalChainExternalEvmPreflightRequest {
            request_id: request.request_id,
            next_period: request.period,
            expected_prior: request.prior_state,
            concrete_chain_identity: marker.identity.chain_id,
        }) {
            Ok(reopened) => reopened,
            Err(reopen_error) => {
                return anyhow::anyhow!(
                    "{cause:#}; FINAL_CHAIN_CONCRETE_DISCARD_REOPEN_FAILED: {reopen_error:#}"
                );
            }
        };
    let reopened_provenance = match decode_concrete_state_provenance(
        &reopened.concrete_provenance_rlp,
    ) {
        Ok(provenance) => provenance,
        Err(provenance_error) => {
            return anyhow::anyhow!(
                "{cause:#}; FINAL_CHAIN_CONCRETE_DISCARD_REOPEN_PROVENANCE_INVALID: {provenance_error:#}"
            );
        }
    };
    if !reopened.succeeded
        || reopened.request_id != request.request_id
        || reopened.state_api_epoch != discard.state_api_epoch
        || reopened.committed != request.prior_state
        || !reopened.pending_concrete_marker_rlp.is_empty()
        || reopened_provenance.identity != marker.identity
        || reopened_provenance.committed_state.period != request.prior_state.period.as_u64()
        || reopened_provenance.committed_state.root != request.prior_state.state_root
    {
        return anyhow::anyhow!(
            "{cause:#}; FINAL_CHAIN_CONCRETE_DISCARD_REOPEN_MISMATCH: {}",
            reopened.error_code
        );
    }
    if let Err(reset_error) = final_chain
        .complete_reward_scheduler_verified_reopen(reopened.state_api_epoch, reopened.committed)
    {
        return anyhow::anyhow!(
            "{cause:#}; FINAL_CHAIN_REWARD_SCHEDULER_DISCARD_REOPEN_FAILED: {reset_error:#}"
        );
    }
    if let Err(clear_error) = final_chain.complete_reward_scheduler_verified_discard_cleanup(
        request.request_id,
        discard.state_api_epoch,
    ) {
        return anyhow::anyhow!(
            "{cause:#}; FINAL_CHAIN_CONCRETE_PENDING_PUBLICATION_CLEAR_AFTER_DISCARD_FAILED: {clear_error:#}"
        );
    }
    cause
}

/// Reopens StateAPI after an ambiguous concrete commit call and classifies the
/// only two safe outcomes. An exact prior descriptor is discarded/cleared; an
/// exact planned descriptor is accepted only with byte-identical Rust-authored
/// provenance and no staged marker. Every other observation leaves the durable
/// pending-publication marker intact for startup recovery.
pub(super) fn classify_ambiguous_concrete_commit<E: FinalChainExecutionLeaf>(
    final_chain: &FinalChain,
    leaf: &E,
    request: &FinalChainEvmExecutionRequest,
    intent: &FinalChainExternalEvmStateCommitIntent,
    cause: anyhow::Error,
) -> Result<FinalChainExternalEvmStateCommitResult, anyhow::Error> {
    let marker = decode_concrete_execution_marker(&request.concrete_marker_rlp)
        .context("FINAL_CHAIN_CONCRETE_AMBIGUOUS_COMMIT_MARKER_INVALID")?;
    let observed = leaf
        .load_committed_state_descriptor(&FinalChainExternalEvmPreflightRequest {
            request_id: request.request_id,
            next_period: request.period,
            expected_prior: request.prior_state,
            concrete_chain_identity: marker.identity.chain_id,
        })
        .with_context(|| format!("{cause:#}; FINAL_CHAIN_CONCRETE_COMMIT_REOPEN_FAILED"))?;
    ensure!(
        observed.succeeded && observed.request_id == request.request_id,
        "{cause:#}; FINAL_CHAIN_CONCRETE_COMMIT_REOPEN_IDENTITY_MISMATCH: {}",
        observed.error_code
    );
    validate_state_api_epoch_observation(request.state_api_epoch, observed.state_api_epoch)
        .with_context(|| format!("{cause:#}; FINAL_CHAIN_CONCRETE_COMMIT_REOPEN"))?;
    let observed_provenance = decode_concrete_state_provenance(&observed.concrete_provenance_rlp)
        .context("FINAL_CHAIN_CONCRETE_COMMIT_REOPEN_PROVENANCE_INVALID")?;
    final_chain.verify_or_initialize_concrete_state_pairing(observed_provenance.identity)?;

    let expected_committed = FinalChainExternalEvmCommittedStateDescriptor {
        period: intent.period,
        state_root: intent.post_rewards_state_root,
    };
    if observed.committed == expected_committed {
        ensure!(
            observed.pending_concrete_marker_rlp.is_empty(),
            "{cause:#}; FINAL_CHAIN_CONCRETE_COMMIT_REOPEN_COMMITTED_WITH_PENDING_MARKER"
        );
        ensure!(
            observed.concrete_provenance_rlp == intent.concrete_provenance_rlp,
            "{cause:#}; FINAL_CHAIN_CONCRETE_COMMIT_REOPEN_PROVENANCE_MISMATCH"
        );
        return Ok(FinalChainExternalEvmStateCommitResult {
            request_id: intent.request_id,
            state_api_epoch: intent.state_api_epoch,
            plan_id: intent.plan_id,
            period: intent.period,
            publication_block_hash: intent.publication_block_hash,
            prior_state: intent.prior_state,
            post_transaction_state_root: intent.post_transaction_state_root,
            post_rewards_state_root: intent.post_rewards_state_root,
            concrete_marker_rlp: intent.concrete_marker_rlp.clone(),
            concrete_projection_rlp: intent.concrete_projection_rlp.clone(),
            concrete_projection_hash: intent.concrete_projection_hash,
            concrete_provenance_rlp: intent.concrete_provenance_rlp.clone(),
            committed_state: Some(expected_committed),
            status: FINAL_CHAIN_EVM_LIFECYCLE_STATUS_COMMITTED,
            error_code: String::new(),
        });
    }
    if observed.committed == request.prior_state {
        if observed.pending_concrete_marker_rlp == request.concrete_marker_rlp {
            return Err(discard_concrete_after_failure(
                final_chain,
                leaf,
                request,
                cause,
            ));
        }
        ensure!(
            observed.pending_concrete_marker_rlp.is_empty(),
            "{cause:#}; FINAL_CHAIN_CONCRETE_COMMIT_REOPEN_PRIOR_WITH_FOREIGN_MARKER"
        );
        final_chain
            .clear_uncommitted_external_evm_pending_publication_marker(
                request.request_id,
                observed.state_api_epoch,
            )
            .with_context(|| {
                format!("{cause:#}; FINAL_CHAIN_CONCRETE_PENDING_PUBLICATION_CLEAR_FAILED")
            })?;
        return Err(cause);
    }
    anyhow::bail!(
        "{cause:#}; FINAL_CHAIN_CONCRETE_COMMIT_REOPEN_AMBIGUOUS_DESCRIPTOR: period {} root {:02x?}",
        observed.committed.period.as_u64(),
        observed.committed.state_root
    )
}

/// Authorizes cleanup of a StateAPI transition staged before Rust could
/// persist its publication marker.
///
/// All crash points from immediately after physical staging through rewards
/// planning are externally equivalent: StateAPI still reports the exact prior
/// committed descriptor plus one next-generation marker, while native
/// FinalChain has no pending publication. Such state is safe only to discard;
/// a foreign identity, generation, prior descriptor, or non-consecutive period
/// is never treated as retryable work.
pub(super) fn orphaned_concrete_discard_request(
    expected_prior: FinalChainExternalEvmCommittedStateDescriptor,
    provenance: &FinalChainConcreteStateProvenance,
    pending_marker_rlp: &[u8],
    state_api_epoch: u64,
) -> Result<FinalChainExternalEvmDiscardRequest, anyhow::Error> {
    ensure!(
        state_api_epoch != 0,
        "FINAL_CHAIN_CONCRETE_RECOVERY_ORPHAN_STATE_API_EPOCH_MISSING"
    );
    let marker = decode_concrete_execution_marker(pending_marker_rlp)
        .context("FINAL_CHAIN_CONCRETE_RECOVERY_ORPHAN_MARKER_INVALID")?;
    ensure!(
        marker.identity == provenance.identity,
        "FINAL_CHAIN_CONCRETE_RECOVERY_ORPHAN_IDENTITY_MISMATCH"
    );
    ensure!(
        marker.generation
            == provenance
                .generation
                .checked_add(1)
                .ok_or_else(|| anyhow::anyhow!(
                    "FINAL_CHAIN_CONCRETE_RECOVERY_ORPHAN_GENERATION_OVERFLOW"
                ))?,
        "FINAL_CHAIN_CONCRETE_RECOVERY_ORPHAN_GENERATION_MISMATCH"
    );
    ensure!(
        marker.prior_state.period == expected_prior.period.as_u64()
            && marker.prior_state.root == expected_prior.state_root
            && provenance.committed_state.period == expected_prior.period.as_u64()
            && provenance.committed_state.root == expected_prior.state_root,
        "FINAL_CHAIN_CONCRETE_RECOVERY_ORPHAN_PRIOR_MISMATCH"
    );
    let expected_period = expected_prior
        .period
        .checked_next()
        .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_CONCRETE_RECOVERY_PERIOD_OVERFLOW"))?;
    ensure!(
        marker.period == expected_period.as_u64(),
        "FINAL_CHAIN_CONCRETE_RECOVERY_ORPHAN_PERIOD_MISMATCH"
    );
    Ok(FinalChainExternalEvmDiscardRequest {
        request_id: concrete_state_bytes_digest(pending_marker_rlp),
        expected_state_api_epoch: state_api_epoch,
        period: expected_period,
        concrete_marker_rlp: pending_marker_rlp.to_vec(),
        marker_hash: concrete_state_bytes_digest(pending_marker_rlp),
        prior_state: expected_prior,
    })
}
