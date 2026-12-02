//! Checks recovery and discard authority across crash boundaries.

use super::*;

#[test]
fn recovery_authority_completes_only_for_successful_terminal_reports() {
    let mut report = FinalChainExternalEvmPublicationReport {
        status: FINAL_CHAIN_EVM_PUBLICATION_STATUS_REJECTED,
        error_code: "rejected".to_owned(),
        ..Default::default()
    };
    assert!(!recovery_report_completed(&report));

    report.status = FINAL_CHAIN_EVM_PUBLICATION_STATUS_ALREADY_APPLIED;
    report.error_code.clear();
    assert!(recovery_report_completed(&report));

    report.recovery_discard_required = true;
    assert!(!recovery_report_completed(&report));
}

fn recovery_fact() -> FinalChainExternalEvmRecoveryFact {
    let prior_state = test_prior_state();
    let request_id = [0x11; 32];
    let plan_id = [0x22; 32];
    let period = FinalChainBlockNumber::new(7);
    let publication_block_hash = [0x33; 32];
    let post_transaction_state_root = [0x44; 32];
    let post_rewards_state_root = [0x55; 32];
    let identity = FinalChainConcreteIdentity {
        policy_version: 1,
        database_id: [0x66; 32],
        chain_id: [0x77; 32],
    };
    let concrete_marker = FinalChainConcreteExecutionMarker {
        identity,
        generation: 7,
        plan_hash: [0x88; 32],
        period: period.as_u64(),
        prior_state: FinalChainConcreteState {
            period: prior_state.period.as_u64(),
            root: prior_state.state_root,
        },
        transactions_hash: [0x99; 32],
        rewards_hash: [0xaa; 32],
    };
    let expected_concrete_marker_rlp = encode_concrete_execution_marker(&concrete_marker);
    let expected_concrete_provenance_rlp =
        encode_concrete_state_provenance(&FinalChainConcreteStateProvenance {
            identity,
            generation: concrete_marker.generation,
            plan_hash: concrete_marker.plan_hash,
            committed_state: FinalChainConcreteState {
                period: period.as_u64(),
                root: post_rewards_state_root,
            },
            transactions_hash: concrete_marker.transactions_hash,
            rewards_hash: concrete_marker.rewards_hash,
            projection_hash: [0xbb; 32],
            catalog_hash: [0xcc; 32],
        });
    FinalChainExternalEvmRecoveryFact {
        lifecycle_id: final_chain_external_evm_lifecycle_id(
            request_id,
            plan_id,
            period,
            publication_block_hash,
            prior_state,
            post_transaction_state_root,
            post_rewards_state_root,
        ),
        request_id,
        plan_id,
        period,
        publication_block_hash,
        prior_state,
        post_transaction_state_root,
        post_rewards_state_root,
        finalized_head: prior_state,
        finalized_block_hash: None,
        finalized_block_state: None,
        committed_state: Some(FinalChainExternalEvmCommittedStateDescriptor {
            period,
            state_root: post_rewards_state_root,
        }),
        expected_concrete_marker_rlp,
        observed_concrete_provenance_rlp: expected_concrete_provenance_rlp.clone(),
        expected_concrete_provenance_rlp,
        pending_concrete_marker_rlp: Vec::new(),
    }
}

fn orphaned_recovery_state() -> (
    FinalChainExternalEvmCommittedStateDescriptor,
    FinalChainConcreteStateProvenance,
    FinalChainConcreteExecutionMarker,
) {
    let fact = recovery_fact();
    let marker = decode_concrete_execution_marker(&fact.expected_concrete_marker_rlp).unwrap();
    let committed = FinalChainConcreteState {
        period: fact.prior_state.period.as_u64(),
        root: fact.prior_state.state_root,
    };
    let provenance = FinalChainConcreteStateProvenance {
        identity: marker.identity,
        generation: marker.generation - 1,
        plan_hash: [0x42; 32],
        committed_state: committed,
        transactions_hash: [0x43; 32],
        rewards_hash: [0x44; 32],
        projection_hash: [0x45; 32],
        catalog_hash: [0x46; 32],
    };
    (fact.prior_state, provenance, marker)
}

#[test]
fn orphaned_concrete_stage_authorizes_only_exact_next_generation_discard() {
    let (prior, provenance, marker) = orphaned_recovery_state();
    let encoded = encode_concrete_execution_marker(&marker);
    let discard = orphaned_concrete_discard_request(prior, &provenance, &encoded, 17).unwrap();
    assert_eq!(discard.period, marker.period.into());
    assert_eq!(discard.prior_state, prior);
    assert_eq!(discard.concrete_marker_rlp, encoded);
    assert_eq!(discard.marker_hash, concrete_state_bytes_digest(&encoded));
    assert_eq!(discard.expected_state_api_epoch, 17);

    let error = orphaned_concrete_discard_request(prior, &provenance, &encoded, 0)
        .expect_err("zero cannot identify a live StateAPI transition");
    assert!(
        error
            .to_string()
            .contains("FINAL_CHAIN_CONCRETE_RECOVERY_ORPHAN_STATE_API_EPOCH_MISSING")
    );
}

#[test]
fn state_api_epoch_validators_reject_foreign_discard_and_reopen_instances() {
    assert!(validate_state_api_epoch_observation(17, 17).is_ok());
    assert!(validate_state_api_epoch_observation(17, 18).is_err());
    assert!(validate_state_api_epoch_observation(0, 0).is_err());

    let request = FinalChainExternalEvmDiscardRequest {
        expected_state_api_epoch: 17,
        ..Default::default()
    };
    let valid = FinalChainExternalEvmDiscardReport {
        previous_state_api_epoch: 17,
        state_api_epoch: 18,
        ..Default::default()
    };
    assert!(validate_discard_epoch_transition(&request, &valid).is_ok());
    for invalid in [
        FinalChainExternalEvmDiscardReport {
            previous_state_api_epoch: 16,
            ..valid.clone()
        },
        FinalChainExternalEvmDiscardReport {
            state_api_epoch: 17,
            ..valid.clone()
        },
        FinalChainExternalEvmDiscardReport {
            state_api_epoch: 0,
            ..valid.clone()
        },
    ] {
        assert!(validate_discard_epoch_transition(&request, &invalid).is_err());
    }

    let reopened = FinalChainExternalEvmPreflightReport {
        state_api_epoch: 18,
        ..Default::default()
    };
    assert!(validate_reopened_state_api_epoch(&valid, &reopened).is_ok());
    assert!(
        validate_reopened_state_api_epoch(
            &valid,
            &FinalChainExternalEvmPreflightReport {
                state_api_epoch: 19,
                ..Default::default()
            }
        )
        .is_err()
    );
}

#[test]
fn orphaned_concrete_stage_rejects_foreign_ahead_and_stale_markers() {
    let (prior, provenance, marker) = orphaned_recovery_state();
    let mut cases = Vec::new();

    let mut foreign = marker.clone();
    foreign.identity.database_id[0] ^= 0xff;
    cases.push((
        foreign,
        "FINAL_CHAIN_CONCRETE_RECOVERY_ORPHAN_IDENTITY_MISMATCH",
    ));

    let mut stale = marker.clone();
    stale.generation -= 1;
    cases.push((
        stale,
        "FINAL_CHAIN_CONCRETE_RECOVERY_ORPHAN_GENERATION_MISMATCH",
    ));

    let mut wrong_prior = marker.clone();
    wrong_prior.prior_state.root[0] ^= 0xff;
    cases.push((
        wrong_prior,
        "FINAL_CHAIN_CONCRETE_RECOVERY_ORPHAN_PRIOR_MISMATCH",
    ));

    let mut ahead = marker;
    ahead.period += 1;
    cases.push((ahead, "FINAL_CHAIN_CONCRETE_RECOVERY_ORPHAN_MARKER_INVALID"));

    for (candidate, expected) in cases {
        let error = orphaned_concrete_discard_request(
            prior,
            &provenance,
            &encode_concrete_execution_marker(&candidate),
            17,
        )
        .unwrap_err();
        assert!(error.to_string().contains(expected), "{error:#}");
    }
}

#[test]
fn external_evm_recovery_decides_each_crash_boundary_without_mutation() {
    let after_state_commit = recovery_fact();
    assert_eq!(
        validate_external_evm_recovery_fact(&after_state_commit).status,
        FINAL_CHAIN_EVM_RECOVERY_DECISION_READY_TO_PUBLISH
    );

    let mut before_state_commit = recovery_fact();
    before_state_commit.committed_state = Some(before_state_commit.prior_state);
    let expected =
        decode_concrete_state_provenance(&before_state_commit.expected_concrete_provenance_rlp)
            .unwrap();
    before_state_commit.observed_concrete_provenance_rlp =
        encode_concrete_state_provenance(&FinalChainConcreteStateProvenance {
            generation: expected.generation - 1,
            committed_state: FinalChainConcreteState {
                period: before_state_commit.prior_state.period.as_u64(),
                root: before_state_commit.prior_state.state_root,
            },
            ..expected
        });
    before_state_commit.pending_concrete_marker_rlp =
        before_state_commit.expected_concrete_marker_rlp.clone();
    assert_eq!(
        validate_external_evm_recovery_fact(&before_state_commit).status,
        FINAL_CHAIN_EVM_RECOVERY_DECISION_CLEAR_UNCOMMITTED
    );
    let before_decision = validate_external_evm_recovery_fact(&before_state_commit);
    let discard =
        external_evm_recovery_discard_request(&before_state_commit, &before_decision, 17).unwrap();
    assert_eq!(discard.request_id, before_state_commit.request_id);
    assert_eq!(discard.period, before_state_commit.period);
    assert_eq!(discard.prior_state, before_state_commit.prior_state);
    assert_eq!(
        discard.concrete_marker_rlp,
        before_state_commit.expected_concrete_marker_rlp
    );
    assert_eq!(
        discard.marker_hash,
        concrete_state_bytes_digest(&discard.concrete_marker_rlp)
    );

    let mut after_publication = recovery_fact();
    after_publication.finalized_head = FinalChainExternalEvmCommittedStateDescriptor {
        period: after_publication.period,
        state_root: after_publication.post_rewards_state_root,
    };
    after_publication.finalized_block_hash = Some(after_publication.publication_block_hash);
    after_publication.finalized_block_state = Some(after_publication.finalized_head);
    assert_eq!(
        validate_external_evm_recovery_fact(&after_publication).status,
        FINAL_CHAIN_EVM_RECOVERY_DECISION_ALREADY_PUBLISHED
    );
}

#[test]
fn external_evm_recovery_fails_closed_on_gap_ahead_root_stale_and_ambiguous_facts() {
    let mut cases = Vec::new();

    let mut gap = recovery_fact();
    gap.period = 8.into();
    cases.push((gap, "FINAL_CHAIN_EVM_RECOVERY_PERIOD_GAP"));

    let mut ahead = recovery_fact();
    ahead.committed_state = Some(FinalChainExternalEvmCommittedStateDescriptor {
        period: 8.into(),
        state_root: [0x66; 32],
    });
    cases.push((ahead, "FINAL_CHAIN_EVM_RECOVERY_COMMITTED_STATE_AHEAD"));

    let mut wrong_root = recovery_fact();
    wrong_root.committed_state.as_mut().unwrap().state_root[0] ^= 0xff;
    cases.push((
        wrong_root,
        "FINAL_CHAIN_EVM_RECOVERY_COMMITTED_ROOT_MISMATCH",
    ));

    let mut stale = recovery_fact();
    stale.finalized_head.period = stale.period;
    stale.finalized_head.state_root = stale.post_rewards_state_root;
    cases.push((stale, "FINAL_CHAIN_EVM_RECOVERY_STALE_MARKER_OR_HEAD_AHEAD"));

    let mut ambiguous = recovery_fact();
    ambiguous.committed_state = None;
    cases.push((
        ambiguous,
        "FINAL_CHAIN_EVM_RECOVERY_COMMITTED_DESCRIPTOR_MISSING",
    ));

    let mut wrong_identity = recovery_fact();
    wrong_identity.lifecycle_id[0] ^= 0xff;
    cases.push((
        wrong_identity,
        "FINAL_CHAIN_EVM_RECOVERY_LIFECYCLE_ID_MISMATCH",
    ));

    for (fact, error_code) in cases {
        let decision = validate_external_evm_recovery_fact(&fact);
        assert_eq!(decision.status, FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED);
        assert_eq!(decision.error_code, error_code);
    }
}

#[test]
fn external_evm_recovery_rejects_duplicate_block_mismatch() {
    let mut fact = recovery_fact();
    fact.finalized_head = FinalChainExternalEvmCommittedStateDescriptor {
        period: fact.period,
        state_root: fact.post_rewards_state_root,
    };
    fact.finalized_block_hash = Some([0xee; 32]);
    fact.finalized_block_state = Some(fact.finalized_head);
    let decision = validate_external_evm_recovery_fact(&fact);
    assert_eq!(decision.status, FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED);
    assert_eq!(
        decision.error_code,
        "FINAL_CHAIN_EVM_RECOVERY_EXISTING_BLOCK_HASH_MISMATCH"
    );
}

#[test]
fn external_evm_recovery_requires_identical_committed_provenance() {
    let mut fact = recovery_fact();
    let mut observed =
        decode_concrete_state_provenance(&fact.observed_concrete_provenance_rlp).unwrap();
    observed.projection_hash[0] ^= 0xff;
    fact.observed_concrete_provenance_rlp = encode_concrete_state_provenance(&observed);

    let decision = validate_external_evm_recovery_fact(&fact);
    assert_eq!(decision.status, FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED);
    assert_eq!(
        decision.error_code,
        "FINAL_CHAIN_EVM_RECOVERY_COMMITTED_PROVENANCE_MISMATCH"
    );
}

#[test]
fn external_evm_recovery_rejects_foreign_pending_concrete_marker() {
    let mut fact = recovery_fact();
    fact.pending_concrete_marker_rlp = fact.expected_concrete_marker_rlp.clone();
    fact.pending_concrete_marker_rlp[0] ^= 0x01;

    let decision = validate_external_evm_recovery_fact(&fact);
    assert_eq!(decision.status, FINAL_CHAIN_EVM_RECOVERY_DECISION_REJECTED);
    assert_eq!(
        decision.error_code,
        "FINAL_CHAIN_EVM_RECOVERY_PENDING_CONCRETE_MARKER_MISMATCH"
    );
}
