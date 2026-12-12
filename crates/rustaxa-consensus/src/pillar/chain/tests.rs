//! Checks pillar storage and the ordering of validator count changes.

use super::*;
use rustaxa_storage::{Config, Storage};
use std::path::PathBuf;

fn unique_temp_dir(name: &str) -> PathBuf {
    crate::test_paths::new_path(name)
}

fn addr(value: u64) -> H160 {
    H160::from_low_u64_be(value)
}

fn hash(value: u64) -> H256 {
    H256::from_low_u64_be(value)
}

fn vote_count(address: u64, vote_count: u64) -> PillarValidatorVoteCount {
    PillarValidatorVoteCount {
        address: addr(address),
        vote_count,
    }
}

#[test]
fn pillar_storage_helpers_persist_current_vote_and_finalized_block() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pillar_storage_helpers");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");

        save_current_pillar_block_data_storage(&storage, &[0xC1, 0x01])
            .expect("current pillar data should persist");
        save_own_pillar_block_vote_storage(&storage, &[0xC1, 0x02])
            .expect("own pillar vote should persist");
        save_finalized_pillar_block_storage(&storage, 42, &[0xC1, 0x03])
            .expect("finalized pillar block should persist");

        assert_eq!(
            storage
                .pillar()
                .current_data_rlp()
                .expect("current pillar data should load"),
            Some(vec![0xC1, 0x01]),
        );
        assert_eq!(
            storage
                .pillar()
                .own_vote_rlp()
                .expect("own pillar vote should load"),
            Some(vec![0xC1, 0x02]),
        );
        assert_eq!(
            storage.pillar().rlp(42).expect("pillar block should load"),
            Some(vec![0xC1, 0x03]),
        );
        assert_eq!(
            load_current_pillar_block_data_storage(&storage)
                .expect("current pillar data should read"),
            vec![0xC1, 0x01],
        );
        assert_eq!(
            load_own_pillar_block_vote_storage(&storage).expect("own pillar vote should read"),
            vec![0xC1, 0x02],
        );
        assert_eq!(
            load_latest_pillar_block_storage(&storage).expect("latest pillar block should read"),
            vec![0xC1, 0x03],
        );
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn pillar_storage_read_helpers_return_empty_when_missing() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pillar_storage_missing_reads");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");

        assert!(
            load_current_pillar_block_data_storage(&storage)
                .expect("current pillar data should read")
                .is_empty()
        );
        assert!(
            load_own_pillar_block_vote_storage(&storage)
                .expect("own pillar vote should read")
                .is_empty()
        );
        assert!(
            load_latest_pillar_block_storage(&storage)
                .expect("latest pillar block should read")
                .is_empty()
        );
        assert!(
            load_pillar_period_data_storage(&storage, 42)
                .expect("period data should read")
                .is_empty()
        );
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn pillar_storage_helpers_reject_empty_payloads() {
    let temp_dir = unique_temp_dir("rustaxa_consensus_pillar_storage_empty_payloads");
    {
        let storage =
            Storage::new(Config::new(temp_dir.clone())).expect("storage should initialize");

        assert!(
            save_current_pillar_block_data_storage(&storage, &[])
                .expect_err("empty current data should reject")
                .to_string()
                .contains("PILLAR_CURRENT_BLOCK_DATA_EMPTY_PAYLOAD")
        );
        assert!(
            save_own_pillar_block_vote_storage(&storage, &[])
                .expect_err("empty own vote should reject")
                .to_string()
                .contains("PILLAR_OWN_VOTE_EMPTY_PAYLOAD")
        );
        assert!(
            save_finalized_pillar_block_storage(&storage, 42, &[])
                .expect_err("empty pillar block should reject")
                .to_string()
                .contains("PILLAR_FINALIZED_BLOCK_EMPTY_PAYLOAD")
        );
    }

    let _ = std::fs::remove_dir_all(temp_dir);
}

#[test]
fn vote_count_changes_preserve_first_block_order() {
    let changes = plan_pillar_vote_count_changes(
        &[vote_count(3, 30), vote_count(1, 10), vote_count(2, 20)],
        &[],
    )
    .unwrap();

    assert_eq!(
        changes,
        vec![
            PillarValidatorVoteCountChange {
                address: addr(3),
                vote_count_change: 30,
            },
            PillarValidatorVoteCountChange {
                address: addr(1),
                vote_count_change: 10,
            },
            PillarValidatorVoteCountChange {
                address: addr(2),
                vote_count_change: 20,
            },
        ]
    );
}

#[test]
fn vote_count_changes_are_address_ordered_for_later_blocks() {
    let changes = plan_pillar_vote_count_changes(
        &[vote_count(5, 9), vote_count(2, 1), vote_count(4, 4)],
        &[vote_count(5, 3), vote_count(1, 7), vote_count(2, 2)],
    )
    .unwrap();

    assert_eq!(
        changes,
        vec![
            PillarValidatorVoteCountChange {
                address: addr(1),
                vote_count_change: -7,
            },
            PillarValidatorVoteCountChange {
                address: addr(2),
                vote_count_change: -1,
            },
            PillarValidatorVoteCountChange {
                address: addr(4),
                vote_count_change: 4,
            },
            PillarValidatorVoteCountChange {
                address: addr(5),
                vote_count_change: 6,
            },
        ]
    );
}

#[test]
fn vote_count_changes_reject_out_of_range_deltas() {
    let err =
        plan_pillar_vote_count_changes(&[vote_count(1, i32::MAX as u64 + 1)], &[]).unwrap_err();
    assert!(err.to_string().contains("exceeds i32 range"));
}

#[test]
fn pillar_block_linkage_accepts_first_and_valid_next_block() {
    let first = plan_pillar_block_linkage(PillarBlockLinkageFact {
        pillar_block_period: 4,
        pillar_block_previous_hash: H256::zero(),
        first_pillar_block_period: 4,
        pillar_blocks_interval: 4,
        last_finalized_period: None,
        last_finalized_hash: None,
    })
    .unwrap();
    assert!(first.valid);
    assert_eq!(first.status, PillarBlockLinkageStatus::FirstPillarBlock);

    let next = plan_pillar_block_linkage(PillarBlockLinkageFact {
        pillar_block_period: 8,
        pillar_block_previous_hash: hash(44),
        first_pillar_block_period: 4,
        pillar_blocks_interval: 4,
        last_finalized_period: Some(4),
        last_finalized_hash: Some(hash(44)),
    })
    .unwrap();
    assert!(next.valid);
    assert_eq!(next.status, PillarBlockLinkageStatus::Valid);
}

#[test]
fn pillar_block_linkage_reports_mismatches() {
    let wrong_period = plan_pillar_block_linkage(PillarBlockLinkageFact {
        pillar_block_period: 9,
        pillar_block_previous_hash: hash(44),
        first_pillar_block_period: 4,
        pillar_blocks_interval: 4,
        last_finalized_period: Some(4),
        last_finalized_hash: Some(hash(44)),
    })
    .unwrap();
    assert!(!wrong_period.valid);
    assert_eq!(
        wrong_period.status,
        PillarBlockLinkageStatus::PeriodMismatch
    );
    assert_eq!(wrong_period.expected_previous_period, 8);

    let wrong_hash = plan_pillar_block_linkage(PillarBlockLinkageFact {
        pillar_block_period: 8,
        pillar_block_previous_hash: hash(45),
        first_pillar_block_period: 4,
        pillar_blocks_interval: 4,
        last_finalized_period: Some(4),
        last_finalized_hash: Some(hash(44)),
    })
    .unwrap();
    assert!(!wrong_hash.valid);
    assert_eq!(
        wrong_hash.status,
        PillarBlockLinkageStatus::PreviousHashMismatch
    );
}

#[test]
fn pillar_block_creation_consumes_bridge_facts_and_parent_context() {
    let plan = plan_pillar_block_creation(PillarBlockCreationFact {
        pillar_block_period: 18,
        state_root: H256::from_low_u64_be(0xA1),
        bridge_root: H256::from_low_u64_be(0xB2),
        bridge_epoch: H256::from_low_u64_be(0xC3),
        first_pillar_block_period: 10,
        pillar_blocks_interval: 8,
        last_finalized_period: Some(10),
        last_finalized_hash: Some(H256::from_low_u64_be(0xD4)),
    })
    .expect("creation planning should succeed");

    assert!(plan.valid);
    assert_eq!(plan.status, PillarBlockLinkageStatus::Valid);
    assert_eq!(plan.previous_pillar_block_hash, H256::from_low_u64_be(0xD4));
    assert_eq!(plan.state_root, H256::from_low_u64_be(0xA1));
    assert_eq!(plan.bridge_root, H256::from_low_u64_be(0xB2));
    assert_eq!(plan.bridge_epoch, H256::from_low_u64_be(0xC3));
}

#[test]
fn pillar_block_creation_uses_null_parent_for_first_block() {
    let plan = plan_pillar_block_creation(PillarBlockCreationFact {
        pillar_block_period: 10,
        state_root: H256::from_low_u64_be(0xA1),
        bridge_root: H256::from_low_u64_be(0xB2),
        bridge_epoch: H256::from_low_u64_be(0xC3),
        first_pillar_block_period: 10,
        pillar_blocks_interval: 8,
        last_finalized_period: None,
        last_finalized_hash: None,
    })
    .expect("first block planning should succeed");

    assert!(plan.valid);
    assert_eq!(plan.status, PillarBlockLinkageStatus::FirstPillarBlock);
    assert_eq!(plan.previous_pillar_block_hash, H256::zero());
}

#[test]
fn pillar_block_finalization_plans_executor_effects() {
    let requested = hash(10);
    let ready = plan_pillar_block_finalization(PillarBlockFinalizationFact {
        requested_pillar_block_hash: requested,
        has_current_pillar_block: true,
        current_period: 20,
        current_hash: requested,
        threshold_met: true,
        block_weight: 7,
        selected_weight: 5,
        selected_vote_count: 3,
        has_last_finalized_pillar_block: false,
        last_finalized_hash: H256::zero(),
    });
    assert_eq!(ready.status, PillarBlockFinalizationStatus::Ready);
    assert!(ready.return_votes);
    assert!(ready.should_persist);
    assert!(ready.should_emit);

    let missing_votes = plan_pillar_block_finalization(PillarBlockFinalizationFact {
        requested_pillar_block_hash: requested,
        has_current_pillar_block: true,
        current_period: 20,
        current_hash: requested,
        threshold_met: false,
        block_weight: 2,
        selected_weight: 0,
        selected_vote_count: 0,
        has_last_finalized_pillar_block: false,
        last_finalized_hash: H256::zero(),
    });
    assert_eq!(
        missing_votes.status,
        PillarBlockFinalizationStatus::MissingVotes
    );
    assert!(missing_votes.should_request_votes);
    assert!(!missing_votes.return_votes);
}

#[test]
fn pillar_block_finalization_preserves_reject_and_already_finalized_paths() {
    let requested = hash(10);
    let missing_current = plan_pillar_block_finalization(PillarBlockFinalizationFact {
        requested_pillar_block_hash: requested,
        has_current_pillar_block: false,
        current_period: 0,
        current_hash: H256::zero(),
        threshold_met: false,
        block_weight: 0,
        selected_weight: 0,
        selected_vote_count: 0,
        has_last_finalized_pillar_block: false,
        last_finalized_hash: H256::zero(),
    });
    assert_eq!(
        missing_current.status,
        PillarBlockFinalizationStatus::MissingCurrentBlock
    );
    assert!(!missing_current.return_votes);

    let mismatch = plan_pillar_block_finalization(PillarBlockFinalizationFact {
        requested_pillar_block_hash: requested,
        has_current_pillar_block: true,
        current_period: 20,
        current_hash: hash(11),
        threshold_met: true,
        block_weight: 5,
        selected_weight: 5,
        selected_vote_count: 2,
        has_last_finalized_pillar_block: false,
        last_finalized_hash: H256::zero(),
    });
    assert_eq!(
        mismatch.status,
        PillarBlockFinalizationStatus::CurrentBlockHashMismatch
    );
    assert!(!mismatch.return_votes);

    let already_finalized = plan_pillar_block_finalization(PillarBlockFinalizationFact {
        requested_pillar_block_hash: requested,
        has_current_pillar_block: true,
        current_period: 20,
        current_hash: requested,
        threshold_met: true,
        block_weight: 5,
        selected_weight: 5,
        selected_vote_count: 2,
        has_last_finalized_pillar_block: true,
        last_finalized_hash: requested,
    });
    assert_eq!(
        already_finalized.status,
        PillarBlockFinalizationStatus::AlreadyFinalized
    );
    assert!(already_finalized.return_votes);
    assert!(!already_finalized.should_persist);
    assert!(!already_finalized.should_emit);
}

#[test]
fn current_anchor_candidate_validation_has_stable_precedence_and_codes() {
    let anchor = PillarCurrentAnchor {
        period: 40,
        hash: hash(10),
    };
    let missing = plan_pillar_current_anchor_decision(
        None,
        PillarCurrentAnchorDecisionRequest::ValidateCandidate {
            candidate_hash: None,
        },
    );
    assert_eq!(missing.status.as_u8(), 1);
    assert!(!missing.selected);

    let no_candidate = plan_pillar_current_anchor_decision(
        Some(anchor),
        PillarCurrentAnchorDecisionRequest::ValidateCandidate {
            candidate_hash: None,
        },
    );
    assert_eq!(no_candidate.status.as_u8(), 2);

    let mismatch = plan_pillar_current_anchor_decision(
        Some(anchor),
        PillarCurrentAnchorDecisionRequest::ValidateCandidate {
            candidate_hash: Some(hash(11)),
        },
    );
    assert_eq!(mismatch.status.as_u8(), 3);

    let matched = plan_pillar_current_anchor_decision(
        Some(anchor),
        PillarCurrentAnchorDecisionRequest::ValidateCandidate {
            candidate_hash: Some(hash(10)),
        },
    );
    assert_eq!(matched.status.as_u8(), 0);
    assert!(matched.selected);
}

#[test]
fn current_anchor_previous_period_selection_checks_underflow_and_period() {
    let anchor = PillarCurrentAnchor {
        period: 40,
        hash: hash(10),
    };
    let underflow = plan_pillar_current_anchor_decision(
        Some(anchor),
        PillarCurrentAnchorDecisionRequest::SelectPreviousPeriod { pbft_period: 0 },
    );
    assert_eq!(underflow.status.as_u8(), 4);

    let mismatch = plan_pillar_current_anchor_decision(
        Some(anchor),
        PillarCurrentAnchorDecisionRequest::SelectPreviousPeriod { pbft_period: 40 },
    );
    assert_eq!(mismatch.status.as_u8(), 5);

    let selected = plan_pillar_current_anchor_decision(
        Some(anchor),
        PillarCurrentAnchorDecisionRequest::SelectPreviousPeriod { pbft_period: 41 },
    );
    assert_eq!(selected.status.as_u8(), 0);
    assert!(selected.selected);
}

#[test]
fn current_anchor_restart_selection_checks_interval_due_and_overflow() {
    let anchor = PillarCurrentAnchor {
        period: 40,
        hash: hash(10),
    };
    let zero = plan_pillar_current_anchor_decision(
        Some(anchor),
        PillarCurrentAnchorDecisionRequest::RestartPostProcessing {
            pbft_period: 50,
            pillar_blocks_interval: 0,
        },
    );
    assert_eq!(zero.status.as_u8(), 6);

    let not_due = plan_pillar_current_anchor_decision(
        Some(anchor),
        PillarCurrentAnchorDecisionRequest::RestartPostProcessing {
            pbft_period: 49,
            pillar_blocks_interval: 10,
        },
    );
    assert_eq!(not_due.status.as_u8(), 8);

    let due = plan_pillar_current_anchor_decision(
        Some(anchor),
        PillarCurrentAnchorDecisionRequest::RestartPostProcessing {
            pbft_period: 50,
            pillar_blocks_interval: 10,
        },
    );
    assert_eq!(due.status.as_u8(), 0);
    assert!(due.selected);

    let overflow = plan_pillar_current_anchor_decision(
        Some(PillarCurrentAnchor {
            period: u64::MAX,
            hash: hash(10),
        }),
        PillarCurrentAnchorDecisionRequest::RestartPostProcessing {
            pbft_period: u64::MAX,
            pillar_blocks_interval: 1,
        },
    );
    assert_eq!(overflow.status.as_u8(), 7);
}

#[test]
fn pillar_consensus_threshold_handles_full_u64_domain() {
    assert_eq!(plan_pillar_consensus_threshold(0), 1);
    assert_eq!(plan_pillar_consensus_threshold(4), 3);
    assert_eq!(plan_pillar_consensus_threshold(5), 3);
    assert_eq!(
        plan_pillar_consensus_threshold(u64::MAX),
        (u64::MAX / 2) + 1
    );
}

#[test]
fn pillar_finalization_suppresses_overflowing_vote_request_period() {
    let requested = hash(12);
    let plan = plan_pillar_block_finalization(PillarBlockFinalizationFact {
        requested_pillar_block_hash: requested,
        has_current_pillar_block: true,
        current_period: u64::MAX,
        current_hash: requested,
        threshold_met: false,
        block_weight: 0,
        selected_weight: 0,
        selected_vote_count: 0,
        has_last_finalized_pillar_block: false,
        last_finalized_hash: H256::zero(),
    });
    assert_eq!(plan.status, PillarBlockFinalizationStatus::MissingVotes);
    assert!(!plan.should_request_votes);
    assert_eq!(plan.request_votes_period, None);
}
