//! Initializes and recovers the external EVM application state from durable facts.

use super::*;

/// Reads the concrete state descriptor and discards the exact staged transition during recovery.
pub trait FinalChainRecoveryLeaf {
    /// Returns committed state and pending marker from a single StateAPI epoch.
    fn read_committed(
        &self,
        request: &FinalChainExternalEvmPreflightRequest,
    ) -> anyhow::Result<FinalChainExternalEvmPreflightReport>;
    /// Reopens the prior state for the requested marker and epoch. Ambiguous failure invalidates the epoch.
    fn discard_transition(
        &self,
        request: &FinalChainExternalEvmDiscardRequest,
    ) -> anyhow::Result<FinalChainExternalEvmDiscardReport>;
}

impl<T: FinalChainExecutionLeaf> FinalChainRecoveryLeaf for T {
    fn read_committed(
        &self,
        request: &FinalChainExternalEvmPreflightRequest,
    ) -> anyhow::Result<FinalChainExternalEvmPreflightReport> {
        self.load_committed_state_descriptor(request)
    }

    fn discard_transition(
        &self,
        request: &FinalChainExternalEvmDiscardRequest,
    ) -> anyhow::Result<FinalChainExternalEvmDiscardReport> {
        self.discard_staged_state(request)
    }
}

/// Initializes and recovers the paired concrete-state and native FinalChain
/// lifecycle through the sole joint-startup application composition.
///
/// The caller must have freshly constructed both the supplied FinalChain and
/// the leaf's StateAPI, bound them exclusively, and must invoke this operation
/// before exposing either owner for normal execution. The startup privilege is
/// one-shot and tied to the first validated nonzero StateAPI epoch. A generic
/// recovery call cannot manufacture the timer-zero restart fact.
pub fn initialize_and_recover_final_chain_application_state_at_joint_startup<
    E: FinalChainRecoveryLeaf,
>(
    final_chain: &FinalChain,
    leaf: &E,
) -> Result<FinalChainExternalEvmPublicationReport, anyhow::Error> {
    let (report, state_api_epoch) =
        recover_final_chain_application_state_inner(final_chain, leaf, true)?;
    if recovery_report_completed(&report) {
        final_chain.complete_reward_scheduler_recovery(state_api_epoch)?;
    }
    Ok(report)
}

/// Retries recovery for an epoch already bound by joint startup or verified
/// StateAPI reopen.
///
/// This operation never grants startup authority to an unbound FinalChain.
pub fn recover_final_chain_application_state<E: FinalChainRecoveryLeaf>(
    final_chain: &FinalChain,
    leaf: &E,
) -> Result<FinalChainExternalEvmPublicationReport, anyhow::Error> {
    let (report, state_api_epoch) =
        recover_final_chain_application_state_inner(final_chain, leaf, false)?;
    if recovery_report_completed(&report) {
        final_chain.complete_reward_scheduler_recovery(state_api_epoch)?;
    }
    Ok(report)
}

pub(super) fn recovery_report_completed(report: &FinalChainExternalEvmPublicationReport) -> bool {
    !report.recovery_discard_required
        && report.error_code.is_empty()
        && matches!(
            report.status,
            FINAL_CHAIN_EVM_PUBLICATION_STATUS_APPLIED
                | FINAL_CHAIN_EVM_PUBLICATION_STATUS_ALREADY_APPLIED
        )
}

fn recover_final_chain_application_state_inner<E: FinalChainRecoveryLeaf>(
    final_chain: &FinalChain,
    leaf: &E,
    authorize_joint_startup: bool,
) -> Result<(FinalChainExternalEvmPublicationReport, u64), anyhow::Error> {
    let expected_prior = final_chain.committed_state_descriptor()?;
    let concrete_chain_identity = final_chain.concrete_chain_identity()?;
    let request_id = [0; 32];
    let load = || {
        leaf.read_committed(&FinalChainExternalEvmPreflightRequest {
            request_id,
            next_period: expected_prior
                .period
                .checked_next()
                .unwrap_or(expected_prior.period),
            expected_prior,
            concrete_chain_identity,
        })
    };
    let mut observed = load()?;
    ensure!(
        observed.succeeded && observed.request_id == request_id && observed.state_api_epoch != 0,
        "FINAL_CHAIN_CONCRETE_RECOVERY_PREFLIGHT_FAILED: {}",
        observed.error_code
    );
    let provenance = decode_concrete_state_provenance(&observed.concrete_provenance_rlp)
        .context("FINAL_CHAIN_CONCRETE_RECOVERY_PROVENANCE_INVALID")?;
    final_chain.verify_or_initialize_concrete_state_pairing(provenance.identity)?;
    ensure!(
        provenance.identity.chain_id == concrete_chain_identity
            && provenance.committed_state.period == observed.committed.period.as_u64()
            && provenance.committed_state.root == observed.committed.state_root,
        "FINAL_CHAIN_CONCRETE_RECOVERY_PROVENANCE_MISMATCH"
    );
    if authorize_joint_startup {
        final_chain.authorize_reward_scheduler_joint_startup(
            observed.state_api_epoch,
            expected_prior.period,
        )?;
    } else {
        final_chain.validate_reward_scheduler_recovery_epoch(observed.state_api_epoch)?;
    }
    final_chain
        .complete_reward_scheduler_verified_reopen(observed.state_api_epoch, observed.committed)?;
    let has_pending_publication = final_chain.has_external_evm_pending_publication()?;
    if !has_pending_publication {
        ensure!(
            observed.committed == expected_prior,
            "FINAL_CHAIN_CONCRETE_RECOVERY_UNPLANNED_DESCRIPTOR"
        );
        if !observed.pending_concrete_marker_rlp.is_empty() {
            let discard = orphaned_concrete_discard_request(
                expected_prior,
                &provenance,
                &observed.pending_concrete_marker_rlp,
                observed.state_api_epoch,
            )?;
            let discarded = leaf.discard_transition(&discard)?;
            validate_discard_epoch_transition(&discard, &discarded)?;
            ensure!(
                discarded.succeeded
                    && discarded.request_id == discard.request_id
                    && discarded.period == discard.period
                    && discarded.concrete_marker_rlp == discard.concrete_marker_rlp
                    && discarded.marker_hash == discard.marker_hash
                    && discarded.prior_state == discard.prior_state
                    && discarded.committed_state == discard.prior_state,
                "FINAL_CHAIN_CONCRETE_RECOVERY_ORPHAN_DISCARD_MISMATCH: {}",
                discarded.error_code
            );
            final_chain.record_reward_scheduler_verified_discard(
                discarded.previous_state_api_epoch,
                discarded.state_api_epoch,
                discarded.prior_state.period,
            )?;
            let reopened = load()?;
            validate_reopened_state_api_epoch(&discarded, &reopened)?;
            ensure!(
                reopened.succeeded
                    && reopened.request_id == request_id
                    && reopened.committed == expected_prior
                    && reopened.pending_concrete_marker_rlp.is_empty()
                    && reopened.concrete_provenance_rlp == observed.concrete_provenance_rlp,
                "FINAL_CHAIN_CONCRETE_RECOVERY_ORPHAN_REOPEN_MISMATCH: {}",
                reopened.error_code
            );
            final_chain.complete_reward_scheduler_verified_reopen(
                reopened.state_api_epoch,
                reopened.committed,
            )?;
            observed = reopened;
        }
    } else {
        let expected_next = expected_prior
            .period
            .checked_next()
            .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_CONCRETE_RECOVERY_PERIOD_OVERFLOW"))?;
        ensure!(
            observed.committed == expected_prior || observed.committed.period == expected_next,
            "FINAL_CHAIN_CONCRETE_RECOVERY_DESCRIPTOR_GAP"
        );
    }
    let mut report = final_chain.recover_external_evm_pending_publication(
        observed.committed.period.as_u64(),
        observed.committed.state_root,
        observed.concrete_provenance_rlp,
        observed.pending_concrete_marker_rlp,
        observed.state_api_epoch,
    )?;
    if !report.recovery_discard_required {
        return Ok((report, observed.state_api_epoch));
    }
    ensure!(
        report.status == FINAL_CHAIN_EVM_PUBLICATION_STATUS_REJECTED
            && report.error_code == "FINAL_CHAIN_EVM_RECOVERY_EXACT_DISCARD_REQUIRED"
            && report.recovery_concrete_chain_identity == concrete_chain_identity,
        "FINAL_CHAIN_CONCRETE_RECOVERY_DISCARD_NOT_AUTHORIZED"
    );
    let discard = FinalChainExternalEvmDiscardRequest {
        request_id: report.recovery_request_id,
        expected_state_api_epoch: observed.state_api_epoch,
        period: report.recovery_period,
        concrete_marker_rlp: report.recovery_concrete_marker_rlp.clone(),
        marker_hash: report.recovery_marker_hash,
        prior_state: report.recovery_prior_state,
    };
    let discarded = leaf.discard_transition(&discard)?;
    validate_discard_epoch_transition(&discard, &discarded)?;
    ensure!(
        discarded.succeeded
            && discarded.request_id == discard.request_id
            && discarded.period == discard.period
            && discarded.concrete_marker_rlp == discard.concrete_marker_rlp
            && discarded.marker_hash == discard.marker_hash
            && discarded.prior_state == discard.prior_state
            && discarded.committed_state == discard.prior_state,
        "FINAL_CHAIN_CONCRETE_RECOVERY_DISCARD_MISMATCH: {}",
        discarded.error_code
    );
    final_chain.record_reward_scheduler_verified_discard(
        discarded.previous_state_api_epoch,
        discarded.state_api_epoch,
        discarded.prior_state.period,
    )?;
    let reopened = load()?;
    validate_reopened_state_api_epoch(&discarded, &reopened)?;
    ensure!(
        reopened.succeeded
            && reopened.request_id == request_id
            && reopened.committed == discard.prior_state
            && reopened.pending_concrete_marker_rlp.is_empty(),
        "FINAL_CHAIN_CONCRETE_RECOVERY_REOPEN_MISMATCH: {}",
        reopened.error_code
    );
    final_chain
        .complete_reward_scheduler_verified_reopen(reopened.state_api_epoch, reopened.committed)?;
    report = final_chain.recover_external_evm_pending_publication(
        reopened.committed.period.as_u64(),
        reopened.committed.state_root,
        reopened.concrete_provenance_rlp,
        reopened.pending_concrete_marker_rlp,
        reopened.state_api_epoch,
    )?;
    ensure!(
        !report.recovery_discard_required
            && matches!(
                report.status,
                FINAL_CHAIN_EVM_PUBLICATION_STATUS_APPLIED
                    | FINAL_CHAIN_EVM_PUBLICATION_STATUS_ALREADY_APPLIED
            ),
        "FINAL_CHAIN_CONCRETE_RECOVERY_RETRY_REJECTED: {}",
        report.error_code
    );
    Ok((report, reopened.state_api_epoch))
}
