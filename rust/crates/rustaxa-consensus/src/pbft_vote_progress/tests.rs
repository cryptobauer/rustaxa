use super::*;
use crate::consensus_pipeline::{ConsensusEffect, EventOrigin, IngressPayloadRef};
use crate::verified_votes::{TwoTPlusOneInsertOutcome, TwoTPlusOneVotedBlockType};

fn h256(v: u64) -> H256 {
    H256::from_low_u64_be(v)
}

fn h160(v: u64) -> H160 {
    H160::from_low_u64_be(v)
}

fn identity(
    vote_hash: u64,
    block_hash: u64,
    period: u64,
    round: u64,
    step: u64,
    voter: u64,
) -> PbftVoteIdentity {
    PbftVoteIdentity {
        vote_hash: h256(vote_hash),
        block_hash: h256(block_hash),
        period,
        round,
        step,
        voter: h160(voter),
    }
}

fn fact(identity: PbftVoteIdentity, vote_type: PbftVoteType, weight: u64) -> PbftVoteProgressFact {
    PbftVoteProgressFact {
        identity,
        vote_type,
        weight,
        vote_already_known: false,
        carries_proposed_block: true,
        valid_stale_reward_vote: false,
    }
}

const fn context() -> PbftVoteProgressContext {
    PbftVoteProgressContext {
        current_period: 10,
        current_round: 1,
        max_future_period_delta: 1,
        two_t_plus_one_threshold: Some(2),
        require_proposed_block_sidecar: false,
        slashing_enabled: true,
    }
}

const fn add_outcome(
    inserted: bool,
    duplicate_vote_hash: bool,
    conflicting_vote_hash: Option<H256>,
    threshold_decision: Option<ThresholdDecisionOutcome>,
) -> AddVerifiedVoteOutcome {
    AddVerifiedVoteOutcome {
        inserted,
        total_weight: 1,
        votes_count: 1,
        conflicting_vote_hash,
        used_secondary_slot: false,
        duplicate_vote_hash,
        threshold_decision,
    }
}

#[test]
fn status_codes_are_stable_for_bridge_payloads() {
    assert_eq!(PbftVoteProgressStatus::PendingVerifiedVoteInsert.as_u8(), 0);
    assert_eq!(PbftVoteProgressStatus::Accepted.as_u8(), 1);
    assert_eq!(PbftVoteProgressStatus::AcceptedWithProgress.as_u8(), 2);
    assert_eq!(PbftVoteProgressStatus::AlreadyKnown.as_u8(), 3);
    assert_eq!(PbftVoteProgressStatus::DuplicateVerifiedVote.as_u8(), 4);
    assert_eq!(PbftVoteProgressStatus::RejectedStalePeriod.as_u8(), 5);
    assert_eq!(PbftVoteProgressStatus::RejectedFuturePeriod.as_u8(), 6);
    assert_eq!(PbftVoteProgressStatus::RejectedInvalidVote.as_u8(), 7);
    assert_eq!(
        PbftVoteProgressStatus::MissingProposedBlockSidecar.as_u8(),
        8
    );
    assert_eq!(PbftVoteProgressStatus::ConflictingVote.as_u8(), 9);
    assert_eq!(PbftVoteProgressStatus::RejectedExecutorReport.as_u8(), 10);
}

#[test]
fn stale_vote_is_rejected_by_period() {
    let plan = plan_pbft_vote_progress(
        fact(identity(1, 2, 9, 1, 1, 11), PbftVoteType::Cert, 1),
        context(),
        None,
    );

    assert_eq!(plan.status, PbftVoteProgressStatus::RejectedStalePeriod);
    assert!(plan.intents.is_empty());
}

#[test]
fn validated_stale_reward_vote_precheck_defers_persistence_until_insert_succeeds() {
    let mut facts = fact(identity(2, 3, 9, 1, 3, 11), PbftVoteType::Cert, 1);
    facts.valid_stale_reward_vote = true;

    let plan = plan_pbft_vote_progress(facts, context(), None);

    assert_eq!(
        plan.status,
        PbftVoteProgressStatus::PendingVerifiedVoteInsert
    );
    assert!(plan.contains_intent(|intent| matches!(
        intent,
        PbftVoteProgressIntent::InsertVerifiedVote { .. }
    )));
    assert!(!plan.contains_intent(|intent| matches!(
        intent,
        PbftVoteProgressIntent::PersistExtraRewardVote { .. }
    )));

    let post_insert =
        plan_pbft_vote_progress(facts, context(), Some(add_outcome(true, false, None, None)));
    assert!(post_insert.contains_intent(|intent| matches!(
        intent,
        PbftVoteProgressIntent::PersistExtraRewardVote { vote_hash }
            if *vote_hash == facts.identity.vote_hash
    )));
}

#[test]
fn future_vote_is_rejected_by_skew_limit() {
    let plan = plan_pbft_vote_progress(
        fact(identity(3, 4, 13, 1, 1, 11), PbftVoteType::Cert, 1),
        context(),
        None,
    );

    assert_eq!(plan.status, PbftVoteProgressStatus::RejectedFuturePeriod);
    assert!(plan.intents.is_empty());
}

#[test]
fn known_vote_short_circuits_plan_without_insert_intent() {
    let mut facts = fact(identity(5, 6, 10, 1, 1, 11), PbftVoteType::Cert, 1);
    facts.vote_already_known = true;

    let plan = plan_pbft_vote_progress(facts, context(), None);

    assert_eq!(plan.status, PbftVoteProgressStatus::AlreadyKnown);
    assert!(plan.contains_intent(|intent| matches!(
        intent,
        PbftVoteProgressIntent::MarkKnown { vote_hash }
            if *vote_hash == facts.identity.vote_hash
    )));
    assert!(!plan.contains_intent(|intent| matches!(
        intent,
        PbftVoteProgressIntent::InsertVerifiedVote { .. }
    )));
}

#[test]
fn validation_rejects_zero_weight_votes_before_insert_intent() {
    let plan = plan_pbft_vote_progress(
        fact(identity(7, 8, 10, 1, 1, 11), PbftVoteType::Cert, 0),
        context(),
        None,
    );

    assert_eq!(plan.status, PbftVoteProgressStatus::RejectedInvalidVote);
    assert!(plan.intents.is_empty());
}

#[test]
fn valid_vote_precheck_returns_verified_vote_insert_intent() {
    let facts = fact(identity(9, 10, 10, 1, 1, 11), PbftVoteType::Cert, 1);

    let plan = plan_pbft_vote_progress(facts, context(), None);

    assert_eq!(
        plan.status,
        PbftVoteProgressStatus::PendingVerifiedVoteInsert
    );
    assert_eq!(plan.intents.len(), 2);
    assert!(matches!(
        &plan.intents[0],
        PbftVoteProgressIntent::MarkKnown { vote_hash }
            if *vote_hash == facts.identity.vote_hash
    ));
    assert!(matches!(
        &plan.intents[1],
        PbftVoteProgressIntent::InsertVerifiedVote { vote, two_t_plus_one_threshold }
            if vote.vote_hash == facts.identity.vote_hash && *two_t_plus_one_threshold == Some(2)
    ));
}

#[test]
fn accepted_insert_report_emits_gossip_without_progress() {
    let facts = fact(identity(10, 11, 10, 1, 1, 11), PbftVoteType::Cert, 1);
    let report = add_outcome(true, false, None, None);

    let plan = plan_pbft_vote_progress(facts, context(), Some(report));

    assert_eq!(plan.status, PbftVoteProgressStatus::Accepted);
    assert!(
        plan.contains_intent(|intent| matches!(intent, PbftVoteProgressIntent::MarkKnown { .. }))
    );
    assert!(plan.contains_intent(|intent| matches!(
        intent,
        PbftVoteProgressIntent::GossipVote { vote_hash }
            if *vote_hash == facts.identity.vote_hash
    )));
    assert!(!plan.contains_intent(|intent| matches!(
        intent,
        PbftVoteProgressIntent::DrivePbftProgress { .. }
    )));
}

#[test]
fn missing_proposed_block_sidecar_requests_sidecar_without_marking_known() {
    let context = PbftVoteProgressContext {
        require_proposed_block_sidecar: true,
        ..context()
    };
    let mut facts = fact(identity(11, 12, 10, 1, 1, 11), PbftVoteType::Propose, 1);
    facts.carries_proposed_block = false;

    let plan = plan_pbft_vote_progress(facts, context, None);

    assert_eq!(
        plan.status,
        PbftVoteProgressStatus::MissingProposedBlockSidecar
    );
    assert!(plan.contains_intent(|intent| matches!(
        intent,
        PbftVoteProgressIntent::RequestProposedBlockSidecar { block_hash, period }
            if *block_hash == facts.identity.block_hash && *period == facts.identity.period
    )));
    assert!(
        !plan.contains_intent(|intent| matches!(intent, PbftVoteProgressIntent::MarkKnown { .. }))
    );
    assert!(plan.threshold_decision.is_none());
}

#[test]
fn duplicate_conflicting_vote_report_emits_slashing_plan() {
    let facts = fact(identity(13, 14, 10, 2, 5, 11), PbftVoteType::Cert, 1);
    let report = add_outcome(false, false, Some(h256(15)), None);

    let plan = plan_pbft_vote_progress(facts, context(), Some(report));

    assert_eq!(plan.status, PbftVoteProgressStatus::ConflictingVote);
    assert_eq!(plan.conflicting_vote_hash, Some(h256(15)));
    assert!(plan.contains_intent(|intent| matches!(
        intent,
        PbftVoteProgressIntent::ReportSlashing { incoming_vote_hash, conflicting_vote_hash }
            if *incoming_vote_hash == facts.identity.vote_hash && *conflicting_vote_hash == h256(15)
    )));
}

#[test]
fn conflicting_vote_without_slashing_enabled_keeps_conflict_status_without_report_intent() {
    let context = PbftVoteProgressContext {
        slashing_enabled: false,
        ..context()
    };
    let facts = fact(identity(14, 14, 10, 2, 5, 11), PbftVoteType::Cert, 1);
    let report = add_outcome(false, false, Some(h256(15)), None);

    let plan = plan_pbft_vote_progress(facts, context, Some(report));

    assert_eq!(plan.status, PbftVoteProgressStatus::ConflictingVote);
    assert!(
        !plan.contains_intent(|intent| matches!(
            intent,
            PbftVoteProgressIntent::ReportSlashing { .. }
        ))
    );
}

#[test]
fn duplicate_vote_hash_report_maps_to_duplicate_status() {
    let facts = fact(identity(16, 14, 10, 2, 5, 11), PbftVoteType::Cert, 1);
    let report = add_outcome(false, true, None, None);

    let plan = plan_pbft_vote_progress(facts, context(), Some(report));

    assert_eq!(plan.status, PbftVoteProgressStatus::DuplicateVerifiedVote);
    assert!(
        plan.contains_intent(|intent| matches!(intent, PbftVoteProgressIntent::MarkKnown { .. }))
    );
    assert!(
        !plan.contains_intent(|intent| matches!(
            intent,
            PbftVoteProgressIntent::ReportSlashing { .. }
        ))
    );
}

#[test]
fn secondary_next_vote_insert_report_is_accepted_without_slashing() {
    let facts = fact(identity(18, 0, 10, 2, 5, 11), PbftVoteType::Next, 1);
    let mut report = add_outcome(true, false, None, None);
    report.used_secondary_slot = true;

    let plan = plan_pbft_vote_progress(facts, context(), Some(report));

    assert_eq!(plan.status, PbftVoteProgressStatus::Accepted);
    assert!(matches!(
        plan.add_vote_outcome,
        Some(outcome) if outcome.used_secondary_slot
    ));
    assert!(
        !plan.contains_intent(|intent| matches!(
            intent,
            PbftVoteProgressIntent::ReportSlashing { .. }
        ))
    );
}

#[test]
fn threshold_progress_creates_drive_progress_intent() {
    let facts = fact(identity(17, 18, 10, 2, 5, 11), PbftVoteType::Cert, 2);
    let threshold = ThresholdDecisionOutcome {
        t_plus_one_reached: false,
        network_t_plus_one_step_updated: false,
        two_t_plus_one_reached: true,
        two_t_plus_one_kind: Some(TwoTPlusOneVotedBlockType::CertVotedBlock),
        two_t_plus_one_insert_outcome: Some(TwoTPlusOneInsertOutcome {
            round_found: true,
            inserted: true,
        }),
    };
    let report = add_outcome(true, false, None, Some(threshold));

    let plan = plan_pbft_vote_progress(facts, context(), Some(report));

    assert_eq!(plan.status, PbftVoteProgressStatus::AcceptedWithProgress);
    assert!(plan.contains_intent(|intent| matches!(
        intent,
        PbftVoteProgressIntent::DrivePbftProgress { period, round }
            if *period == facts.identity.period && *round == facts.identity.round
    )));
    assert!(
        plan.threshold_decision
            .expect("threshold decision")
            .two_t_plus_one_reached
    );
}

#[test]
fn domain_plan_projects_to_generic_consensus_plan_in_intent_order() {
    let facts = fact(identity(19, 20, 10, 2, 5, 11), PbftVoteType::Cert, 1);
    let report = add_outcome(true, false, None, None);
    let plan = plan_pbft_vote_progress(facts, context(), Some(report));

    let consensus_plan = plan.to_consensus_plan(EventOrigin::IngressPayload(IngressPayloadRef(77)));

    assert_eq!(consensus_plan.pipeline, PipelineKind::PbftVoteProgress);
    assert_eq!(
        consensus_plan.effects,
        vec![ConsensusEffect::MarkKnown, ConsensusEffect::Gossip]
    );
}
