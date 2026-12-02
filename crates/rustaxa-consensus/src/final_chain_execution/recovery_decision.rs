//! Validates storage and state descriptors to classify each crash boundary.

use super::*;

/// Validates durable marker, FinalChain, and concrete-state facts without
/// mutating either persistence owner.
///
/// Normal live recovery returns `READY_TO_PUBLISH`. An exact duplicate block
/// returns `ALREADY_PUBLISHED`, while a concrete descriptor still equal to the
/// exact prior state proves the staged commit was not durable and returns
/// `CLEAR_UNCOMMITTED`. Every gap, ahead descriptor, root mismatch, stale
/// identity, missing observation, or ambiguous outcome is rejected and must
/// leave the marker intact.
pub fn validate_external_evm_recovery_fact(
    fact: &FinalChainExternalEvmRecoveryFact,
) -> FinalChainExternalEvmRecoveryDecision {
    let decision = |status, error_code: &str| FinalChainExternalEvmRecoveryDecision {
        lifecycle_id: fact.lifecycle_id,
        request_id: fact.request_id,
        plan_id: fact.plan_id,
        period: fact.period,
        publication_block_hash: fact.publication_block_hash,
        status,
        error_code: error_code.to_string(),
    };
    if fact.request_id == [0; 32]
        || fact.plan_id == [0; 32]
        || fact.publication_block_hash == [0; 32]
        || fact.post_transaction_state_root == [0; 32]
        || fact.post_rewards_state_root == [0; 32]
        || fact.prior_state.state_root == [0; 32]
    {
        return decision(
            FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
            "FINAL_CHAIN_EVM_RECOVERY_IDENTITY_OR_ROOT_MISSING",
        );
    }
    let Some(expected_period) = fact.prior_state.period.checked_next() else {
        return decision(
            FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
            "FINAL_CHAIN_EVM_RECOVERY_PRIOR_PERIOD_OVERFLOW",
        );
    };
    if fact.period != expected_period {
        return decision(
            FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
            "FINAL_CHAIN_EVM_RECOVERY_PERIOD_GAP",
        );
    }
    let expected_marker = match decode_concrete_execution_marker(&fact.expected_concrete_marker_rlp)
    {
        Ok(marker) => marker,
        Err(_) => {
            return decision(
                FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
                "FINAL_CHAIN_EVM_RECOVERY_CONCRETE_MARKER_INVALID",
            );
        }
    };
    let expected_provenance =
        match decode_concrete_state_provenance(&fact.expected_concrete_provenance_rlp) {
            Ok(provenance) => provenance,
            Err(_) => {
                return decision(
                    FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
                    "FINAL_CHAIN_EVM_RECOVERY_EXPECTED_PROVENANCE_INVALID",
                );
            }
        };
    let observed_provenance =
        match decode_concrete_state_provenance(&fact.observed_concrete_provenance_rlp) {
            Ok(provenance) => provenance,
            Err(_) => {
                return decision(
                    FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
                    "FINAL_CHAIN_EVM_RECOVERY_OBSERVED_PROVENANCE_INVALID",
                );
            }
        };
    if expected_marker.period != fact.period.as_u64()
        || expected_marker.prior_state.period != fact.prior_state.period.as_u64()
        || expected_marker.prior_state.root != fact.prior_state.state_root
        || expected_provenance.identity != expected_marker.identity
        || expected_provenance.generation != expected_marker.generation
        || expected_provenance.plan_hash != expected_marker.plan_hash
        || expected_provenance.committed_state.period != fact.period.as_u64()
        || expected_provenance.committed_state.root != fact.post_rewards_state_root
    {
        return decision(
            FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
            "FINAL_CHAIN_EVM_RECOVERY_CONCRETE_PLAN_MISMATCH",
        );
    }
    if observed_provenance.identity != expected_provenance.identity {
        return decision(
            FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
            "FINAL_CHAIN_EVM_RECOVERY_PROVENANCE_IDENTITY_MISMATCH",
        );
    }
    if !fact.pending_concrete_marker_rlp.is_empty()
        && fact.pending_concrete_marker_rlp != fact.expected_concrete_marker_rlp
    {
        return decision(
            FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
            "FINAL_CHAIN_EVM_RECOVERY_PENDING_CONCRETE_MARKER_MISMATCH",
        );
    }
    let expected_lifecycle_id = final_chain_external_evm_lifecycle_id(
        fact.request_id,
        fact.plan_id,
        fact.period,
        fact.publication_block_hash,
        fact.prior_state,
        fact.post_transaction_state_root,
        fact.post_rewards_state_root,
    );
    if fact.lifecycle_id != expected_lifecycle_id {
        return decision(
            FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
            "FINAL_CHAIN_EVM_RECOVERY_LIFECYCLE_ID_MISMATCH",
        );
    }

    if let Some(finalized_block_hash) = fact.finalized_block_hash {
        if finalized_block_hash != fact.publication_block_hash {
            return decision(
                FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
                "FINAL_CHAIN_EVM_RECOVERY_EXISTING_BLOCK_HASH_MISMATCH",
            );
        }
        let expected_published_state = FinalChainExternalEvmCommittedStateDescriptor {
            period: fact.period,
            state_root: fact.post_rewards_state_root,
        };
        if fact.finalized_block_state != Some(expected_published_state) {
            return decision(
                FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
                "FINAL_CHAIN_EVM_RECOVERY_EXISTING_BLOCK_ROOT_MISMATCH",
            );
        }
        if fact.finalized_head.period < fact.period {
            return decision(
                FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
                "FINAL_CHAIN_EVM_RECOVERY_EXISTING_BLOCK_AHEAD_OF_HEAD",
            );
        }
        if fact.committed_state != Some(expected_published_state) {
            return decision(
                FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
                "FINAL_CHAIN_EVM_RECOVERY_DUPLICATE_COMMITTED_DESCRIPTOR_MISMATCH",
            );
        }
        if !fact.pending_concrete_marker_rlp.is_empty() {
            return decision(
                FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
                "FINAL_CHAIN_EVM_RECOVERY_PUBLISHED_WITH_PENDING_CONCRETE_MARKER",
            );
        }
        if fact.observed_concrete_provenance_rlp != fact.expected_concrete_provenance_rlp {
            return decision(
                FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
                "FINAL_CHAIN_EVM_RECOVERY_PUBLISHED_PROVENANCE_MISMATCH",
            );
        }
        return decision(FINAL_CHAIN_EVM_RECOVERY_DECISION_ALREADY_PUBLISHED, "");
    }
    if fact.finalized_block_state.is_some() {
        return decision(
            FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
            "FINAL_CHAIN_EVM_RECOVERY_BLOCK_STATE_WITHOUT_HASH",
        );
    }
    if fact.finalized_head.period != fact.prior_state.period {
        return decision(
            FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
            if fact.finalized_head.period > fact.prior_state.period {
                "FINAL_CHAIN_EVM_RECOVERY_STALE_MARKER_OR_HEAD_AHEAD"
            } else {
                "FINAL_CHAIN_EVM_RECOVERY_FINALIZED_HEAD_BEHIND"
            },
        );
    }
    if fact.finalized_head.state_root != fact.prior_state.state_root {
        return decision(
            FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
            "FINAL_CHAIN_EVM_RECOVERY_FINALIZED_PRIOR_ROOT_MISMATCH",
        );
    }
    let Some(committed_state) = fact.committed_state else {
        return decision(
            FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
            "FINAL_CHAIN_EVM_RECOVERY_COMMITTED_DESCRIPTOR_MISSING",
        );
    };
    if committed_state == fact.prior_state {
        if observed_provenance.committed_state.period != fact.prior_state.period.as_u64()
            || observed_provenance.committed_state.root != fact.prior_state.state_root
            || observed_provenance.generation.checked_add(1) != Some(expected_provenance.generation)
        {
            return decision(
                FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
                "FINAL_CHAIN_EVM_RECOVERY_PRIOR_PROVENANCE_MISMATCH",
            );
        }
        return decision(FINAL_CHAIN_EVM_RECOVERY_DECISION_CLEAR_UNCOMMITTED, "");
    }
    if committed_state.period < fact.prior_state.period {
        return decision(
            FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
            "FINAL_CHAIN_EVM_RECOVERY_COMMITTED_STATE_BEHIND",
        );
    }
    if committed_state.period == fact.prior_state.period {
        return decision(
            FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
            "FINAL_CHAIN_EVM_RECOVERY_COMMITTED_PRIOR_ROOT_MISMATCH",
        );
    }
    if committed_state.period > fact.period {
        return decision(
            FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
            "FINAL_CHAIN_EVM_RECOVERY_COMMITTED_STATE_AHEAD",
        );
    }
    if committed_state.period != fact.period {
        return decision(
            FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
            "FINAL_CHAIN_EVM_RECOVERY_COMMITTED_PERIOD_GAP",
        );
    }
    if committed_state.state_root != fact.post_rewards_state_root {
        return decision(
            FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
            "FINAL_CHAIN_EVM_RECOVERY_COMMITTED_ROOT_MISMATCH",
        );
    }
    if !fact.pending_concrete_marker_rlp.is_empty() {
        return decision(
            FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
            "FINAL_CHAIN_EVM_RECOVERY_COMMITTED_WITH_PENDING_CONCRETE_MARKER",
        );
    }
    if fact.observed_concrete_provenance_rlp != fact.expected_concrete_provenance_rlp {
        return decision(
            FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED,
            "FINAL_CHAIN_EVM_RECOVERY_COMMITTED_PROVENANCE_MISMATCH",
        );
    }
    decision(FINAL_CHAIN_EVM_RECOVERY_DECISION_READY_TO_PUBLISH, "")
}

/// Materializes the exact StateAPI discard instruction for a validated
/// uncommitted recovery fact.
///
/// The executor must treat every field as opaque/correlated input, execute the
/// marker discard once, verify reopen at `prior_state`, and retry recovery with
/// a fresh provenance/pending-marker snapshot. C++ must not decode or derive
/// any part of this instruction.
pub fn external_evm_recovery_discard_request(
    fact: &FinalChainExternalEvmRecoveryFact,
    decision: &FinalChainExternalEvmRecoveryDecision,
    state_api_epoch: u64,
) -> Result<FinalChainExternalEvmDiscardRequest, anyhow::Error> {
    ensure!(
        state_api_epoch != 0,
        "FINAL_CHAIN_EVM_RECOVERY_DISCARD_STATE_API_EPOCH_MISSING"
    );
    ensure!(
        decision.status == FINAL_CHAIN_EVM_RECOVERY_DECISION_CLEAR_UNCOMMITTED
            && decision.lifecycle_id == fact.lifecycle_id
            && decision.request_id == fact.request_id
            && decision.plan_id == fact.plan_id
            && decision.period == fact.period
            && decision.publication_block_hash == fact.publication_block_hash
            && decision.error_code.is_empty(),
        "FINAL_CHAIN_EVM_RECOVERY_DISCARD_DECISION_MISMATCH"
    );
    ensure!(
        !fact.pending_concrete_marker_rlp.is_empty()
            && fact.pending_concrete_marker_rlp == fact.expected_concrete_marker_rlp,
        "FINAL_CHAIN_EVM_RECOVERY_DISCARD_MARKER_MISSING"
    );
    let marker = decode_concrete_execution_marker(&fact.pending_concrete_marker_rlp)
        .context("FINAL_CHAIN_EVM_RECOVERY_DISCARD_MARKER_INVALID")?;
    ensure!(
        marker.period == fact.period.as_u64()
            && marker.prior_state.period == fact.prior_state.period.as_u64()
            && marker.prior_state.root == fact.prior_state.state_root,
        "FINAL_CHAIN_EVM_RECOVERY_DISCARD_MARKER_LINEAGE_MISMATCH"
    );
    Ok(FinalChainExternalEvmDiscardRequest {
        request_id: fact.request_id,
        expected_state_api_epoch: state_api_epoch,
        period: fact.period,
        concrete_marker_rlp: fact.pending_concrete_marker_rlp.clone(),
        marker_hash: concrete_state_bytes_digest(&fact.pending_concrete_marker_rlp),
        prior_state: fact.prior_state,
    })
}
