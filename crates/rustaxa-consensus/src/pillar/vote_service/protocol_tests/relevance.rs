//! Checks relevance and inspection of canonical, unknown, and malformed votes.

use super::*;

#[test]
fn inspect_pillar_vote_recovers_voter_and_signature_status() {
    let (vote, voter) = signed_vote(0x11, 9_999, 77);
    let inspected = pillar_vote_inspect(&vote.encode_rlp()).unwrap();

    assert!(inspected.signature_valid);
    assert_eq!(inspected.status, 0);
    assert_eq!(inspected.period, 9_999);
    assert_eq!(H256::from(inspected.block_hash), H256::from_low_u64_be(77));
    assert_eq!(H256::from(inspected.vote_hash), vote.hash(true));
    assert_eq!(inspected.voter, voter);
}

#[test]
fn inspect_pillar_vote_reports_invalid_signature_without_error() {
    let (mut vote, _) = signed_vote(0x12, 100, 78);
    vote.signature = [0u8; 65];

    let inspected = pillar_vote_inspect(&vote.encode_rlp()).unwrap();

    assert!(!inspected.signature_valid);
    assert_eq!(inspected.status, 1);
    assert_eq!(inspected.voter, [0u8; 20]);
}

#[test]
fn inspect_pillar_vote_rejects_out_of_range_recovery_id() {
    let (mut vote, _) = signed_vote(0x13, 101, 79);
    vote.signature[64] = 4;

    let inspected = pillar_vote_inspect(&vote.encode_rlp()).unwrap();

    assert!(!inspected.signature_valid);
    assert_eq!(inspected.status, 1);
    assert_eq!(inspected.voter, [0u8; 20]);
}

#[test]
fn inspect_pillar_vote_rejects_malformed_rlp() {
    assert!(pillar_vote_inspect(&[1, 2, 3]).is_err());
}

fn relevance_fact(
    vote_period: u64,
    vote_block_hash: u64,
    current_pillar_block_period: Option<u64>,
    current_pillar_block_hash: u64,
    vote_already_known: bool,
) -> PillarVoteRelevanceFact {
    PillarVoteRelevanceFact {
        vote_period,
        vote_block_hash: H256::from_low_u64_be(vote_block_hash).into(),
        current_pillar_block_period: current_pillar_block_period.unwrap_or_default(),
        current_pillar_block_hash: H256::from_low_u64_be(current_pillar_block_hash).into(),
        has_current_pillar_block: current_pillar_block_period.is_some(),
        first_pillar_block_period: 10,
        pillar_blocks_interval: 10,
        vote_already_known,
    }
}

#[test]
fn plan_relevance_with_no_current_block_matches_first_period_plus_one() {
    let fact = relevance_fact(11, 10_001, None, 0, false);

    let plan = plan_pillar_vote_relevance(fact).unwrap();

    assert!(plan.is_relevant);
    assert_eq!(plan.status, 0);
}

#[test]
fn plan_relevance_rejects_hash_mismatch_for_next_period() {
    let fact = relevance_fact(21, 777, Some(20), 333, false);

    let plan = plan_pillar_vote_relevance(fact).unwrap();

    assert!(!plan.is_relevant);
    assert_eq!(plan.status, 4);
}

#[test]
fn plan_relevance_accepts_future_period_relative_to_current() {
    let fact = relevance_fact(31, 888, Some(20), 333, false);

    let plan = plan_pillar_vote_relevance(fact).unwrap();

    assert!(plan.is_relevant);
    assert_eq!(plan.status, 0);
}

#[test]
fn plan_relevance_reports_known_vote_as_irrelevant() {
    let fact = relevance_fact(31, 888, Some(20), 333, true);

    let plan = plan_pillar_vote_relevance(fact).unwrap();

    assert!(!plan.is_relevant);
    assert_eq!(plan.status, 1);
}

#[test]
fn runtime_relevance_derives_known_vote_from_owned_index() {
    let storage_dir = unique_temp_dir("pillar_runtime_relevance");
    let storage = create_storage(storage_dir.to_str().unwrap()).expect("storage should open");
    let runtime = create_pillar_test_service_from_storage(&storage)
        .expect("pillar runtime should initialize");
    let vote = vote(31, 888, 1, 0xD4, 6);
    {
        let mut state = runtime.pillar.lock(false).unwrap();
        state.votes.initialize_period_data(31, 1);
        state
            .votes
            .add_verified_vote(payload_to_vote(clone_payload(&vote)).unwrap())
            .unwrap();
    }

    let plan = runtime
        .pbft_service_pillar_plan_vote_relevance(
            vote.vote_rlp,
            PillarVoteRuntimeRelevanceContext {
                first_pillar_block_period: 10,
                pillar_blocks_interval: 10,
            },
        )
        .unwrap();

    assert!(!plan.is_relevant);
    assert_eq!(plan.status, 1);
    let _ = std::fs::remove_dir_all(storage_dir);
}
