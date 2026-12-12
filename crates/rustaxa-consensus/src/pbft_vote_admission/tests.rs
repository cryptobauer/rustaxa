//! Checks that rejected validation cannot start an insertion session.

use super::*;
use crate::pbft_vote_generation::{PbftVoteGenerationInput, generate_pbft_vote};
use crate::pbft_vote_validation::{PbftVoteValidationStatus, validate_canonical_pbft_vote};
use crate::verified_votes::{PbftVoteType, ThresholdDecisionOutcome};
use k256::ecdsa::SigningKey;
use rustaxa_vdf::vrf;
use tiny_keccak::{Hasher, Keccak};

const NODE_SECRET: [u8; 32] = [0x51; 32];
const VRF_SECRET: [u8; 64] = [
    0x90, 0xf5, 0x9a, 0x7e, 0xe7, 0xa3, 0x92, 0xc8, 0x11, 0xc5, 0xd2, 0x99, 0xb5, 0x57, 0xa4, 0xe0,
    0x9e, 0x61, 0x0d, 0xe7, 0xd1, 0x09, 0xd6, 0xb3, 0xfc, 0xb1, 0x9a, 0xb8, 0xd5, 0x1c, 0x9a, 0x0d,
    0x93, 0x1f, 0x5e, 0x7d, 0xb0, 0x7c, 0x99, 0x69, 0xe4, 0x38, 0xdb, 0x7e, 0x28, 0x7e, 0xab, 0xba,
    0xac, 0xa4, 0x9c, 0xa4, 0x14, 0xf5, 0xf3, 0xa4, 0x02, 0xea, 0x69, 0x97, 0xad, 0xe4, 0x00, 0x81,
];

fn voter_from_secret(secret: &[u8; 32]) -> [u8; 20] {
    let key = SigningKey::from_slice(secret).unwrap();
    let public_key = key.verifying_key().to_sec1_point(false);
    let mut output = [0_u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(&public_key.as_bytes()[1..]);
    hasher.finalize(&mut output);
    output[12..].try_into().unwrap()
}

fn signed_vote_rlp() -> Vec<u8> {
    let generated = generate_pbft_vote(PbftVoteGenerationInput {
        block_hash: [7; 32].into(),
        vote_type: PbftVoteType::Cert,
        period: 12,
        round: 2,
        step: 3,
        node_secret: NODE_SECRET,
        vrf_secret: VRF_SECRET,
        expected_voter: voter_from_secret(&NODE_SECRET).into(),
        expected_vrf_public_key: vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
    })
    .unwrap();
    assert_eq!(generated.status, crate::PbftVoteGenerationStatus::Generated);
    generated.vote_rlp
}

const fn flags() -> PbftVoteEventFactFlags {
    PbftVoteEventFactFlags {
        vote_already_known: false,
        carries_proposed_block: true,
        valid_stale_reward_vote: false,
    }
}

const fn context() -> PbftVoteProgressContext {
    PbftVoteProgressContext {
        current_period: 12,
        current_round: 1,
        max_future_period_delta: 0,
        two_t_plus_one_threshold: Some(10),
        require_proposed_block_sidecar: false,
        slashing_enabled: true,
    }
}

const fn add_outcome(
    inserted: bool,
    threshold_decision: Option<ThresholdDecisionOutcome>,
) -> AddVerifiedVoteOutcome {
    AddVerifiedVoteOutcome {
        inserted,
        total_weight: 42,
        votes_count: 1,
        conflicting_vote_hash: None,
        used_secondary_slot: false,
        duplicate_vote_hash: false,
        threshold_decision,
    }
}

fn validation_facts() -> crate::PbftVoteValidationExternalFacts {
    crate::PbftVoteValidationExternalFacts {
        voter_dpos_ready: true,
        voter_dpos_vote_count: 42,
        total_dpos_ready: true,
        total_dpos_vote_count: 100,
        future_dpos_state: false,
        unknown_error: false,
        vrf_key_ready: true,
        has_vrf_key: true,
        vrf_public_key: vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        strict_vrf: true,
        committee_size: 100,
        number_of_proposers: 20,
        has_preverified_weight: false,
        preverified_weight: 0,
    }
}

#[test]
fn admission_session_derives_fact_then_accepts_executor_report() {
    let vote_rlp = signed_vote_rlp();
    let mut session =
        create_pbft_vote_admission_session(&vote_rlp, 42, flags(), context()).unwrap();

    let precheck = session.precheck();
    assert_eq!(
        precheck.admission_status,
        PbftVoteAdmissionStatus::AwaitingVerifiedVoteInsert
    );
    assert_eq!(precheck.event_status, PbftVoteEventFactStatus::Ready);
    assert!(precheck.progress_fact.is_some());
    assert_eq!(precheck.progress_fact.unwrap().weight, 42);
    assert!(
        precheck
            .pipeline_step
            .unwrap()
            .progress_plan
            .add_vote_outcome
            .is_none()
    );

    let terminal = session.report_verified_vote_add(add_outcome(true, None));
    assert_eq!(terminal.admission_status, PbftVoteAdmissionStatus::Complete);
    assert_eq!(
        terminal.pipeline_step.progress_plan.status,
        PbftVoteProgressStatus::Accepted
    );
}

#[test]
fn validation_backed_admission_uses_calculated_weight() {
    let vote_rlp = signed_vote_rlp();
    let validation = validate_canonical_pbft_vote(&vote_rlp, validation_facts()).unwrap();
    assert_eq!(validation.status, PbftVoteValidationStatus::Valid);
    assert_eq!(validation.calculated_weight, 42);

    let mut session =
        create_pbft_vote_admission_session_from_validation(&validation, flags(), context());
    let precheck = session.precheck();

    assert_eq!(
        precheck.admission_status,
        PbftVoteAdmissionStatus::AwaitingVerifiedVoteInsert
    );
    assert_eq!(
        precheck.validation.as_ref().unwrap().vote_hash,
        validation.vote_hash
    );
    assert_eq!(precheck.event_status, PbftVoteEventFactStatus::Ready);
    assert_eq!(precheck.progress_fact.unwrap().weight, 42);
}

#[test]
fn malformed_vote_completes_without_pipeline_session() {
    let mut session =
        create_pbft_vote_admission_session(&[0x01, 0x02], 42, flags(), context()).unwrap();

    let precheck = session.precheck();
    assert_eq!(
        precheck.admission_status,
        PbftVoteAdmissionStatus::EventRejected
    );
    assert_eq!(precheck.event_status, PbftVoteEventFactStatus::MalformedRlp);
    assert!(precheck.progress_fact.is_none());
    assert!(precheck.pipeline_step.is_none());
    assert!(precheck.complete);
}

#[test]
fn validation_rejection_does_not_create_pipeline_session() {
    let vote_rlp = signed_vote_rlp();
    let validation = validate_canonical_pbft_vote(
        &vote_rlp,
        crate::PbftVoteValidationExternalFacts {
            voter_dpos_ready: false,
            voter_dpos_vote_count: 0,
            total_dpos_ready: true,
            total_dpos_vote_count: 100,
            future_dpos_state: true,
            unknown_error: false,
            vrf_key_ready: false,
            has_vrf_key: false,
            vrf_public_key: [0; 32],
            strict_vrf: true,
            committee_size: 100,
            number_of_proposers: 20,
            has_preverified_weight: false,
            preverified_weight: 0,
        },
    )
    .unwrap();
    assert_eq!(validation.status, PbftVoteValidationStatus::FutureDposState);

    let mut session = PbftVoteAdmissionSession::from_validation(&validation, flags(), context());
    let precheck = session.precheck();
    assert_eq!(
        precheck.admission_status,
        PbftVoteAdmissionStatus::EventRejected
    );
    assert_eq!(
        precheck.event_status,
        PbftVoteEventFactStatus::ValidationRejected
    );
    assert!(precheck.pipeline_step.is_none());
}

#[test]
fn admission_rejects_out_of_order_executor_report() {
    let vote_rlp = signed_vote_rlp();
    let mut session =
        create_pbft_vote_admission_session(&vote_rlp, 42, flags(), context()).unwrap();

    let terminal = session.report_verified_vote_add(add_outcome(true, None));

    assert_eq!(
        terminal.admission_status,
        PbftVoteAdmissionStatus::InvalidStage
    );
    assert_eq!(
        terminal.pipeline_step.progress_plan.status,
        PbftVoteProgressStatus::RejectedExecutorReport
    );
}
