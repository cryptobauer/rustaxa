use super::*;
use crate::pbft_vote_generation::{PbftVoteGenerationInput, generate_pbft_vote};
use crate::pbft_vote_payload::build_weighted_pbft_vote_payload;
use crate::pbft_vote_runtime::RewardVoteCursorSnapshot;
use crate::verified_votes::PbftVoteType;
use ethereum_types::H160;
use k256::ecdsa::SigningKey;
use rustaxa_vdf::vrf;
use tiny_keccak::{Hasher, Keccak};

const NODE_SECRET: [u8; 32] = [0x42; 32];
const VRF_SECRET: [u8; 64] = [
    0x90, 0xf5, 0x9a, 0x7e, 0xe7, 0xa3, 0x92, 0xc8, 0x11, 0xc5, 0xd2, 0x99, 0xb5, 0x57, 0xa4, 0xe0,
    0x9e, 0x61, 0x0d, 0xe7, 0xd1, 0x09, 0xd6, 0xb3, 0xfc, 0xb1, 0x9a, 0xb8, 0xd5, 0x1c, 0x9a, 0x0d,
    0x93, 0x1f, 0x5e, 0x7d, 0xb0, 0x7c, 0x99, 0x69, 0xe4, 0x38, 0xdb, 0x7e, 0x28, 0x7e, 0xab, 0xba,
    0xac, 0xa4, 0x9c, 0xa4, 0x14, 0xf5, 0xf3, 0xa4, 0x02, 0xea, 0x69, 0x97, 0xad, 0xe4, 0x00, 0x81,
];

fn voter() -> H160 {
    let key = SigningKey::from_slice(&NODE_SECRET).unwrap();
    let public_key = key.verifying_key().to_encoded_point(false);
    let mut output = [0_u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(&public_key.as_bytes()[1..]);
    hasher.finalize(&mut output);
    H160::from_slice(&output[12..])
}

fn weighted_vote(block_hash: H256, period: u64, round: u64, step: u64) -> PbftVotePayloadRecord {
    let generated = generate_pbft_vote(PbftVoteGenerationInput {
        block_hash,
        vote_type: match step {
            1 => PbftVoteType::Propose,
            2 => PbftVoteType::Soft,
            3 => PbftVoteType::Cert,
            _ => PbftVoteType::Next,
        },
        period,
        round,
        step,
        node_secret: NODE_SECRET,
        vrf_secret: VRF_SECRET,
        expected_voter: voter(),
        expected_vrf_public_key: vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
    })
    .unwrap();
    assert!(generated.accepted);
    build_weighted_pbft_vote_payload(&generated.vote_rlp, 1).unwrap()
}

struct FakeState {
    reward: Vec<PbftVotePayloadRecord>,
    own: Vec<PbftVoteStorageRecord>,
    soft: Option<VerifiedVotesTwoTPlusOneVotePayloads>,
    proposed: Option<ProposedBlockEntry>,
    pillar: Vec<u8>,
}

impl BroadcastVoteState for FakeState {
    fn reward_votes(&self) -> Result<RewardVotePayloadSnapshot> {
        Ok(RewardVotePayloadSnapshot {
            cursor: RewardVoteCursorSnapshot {
                found: !self.reward.is_empty(),
                period: 0,
                round: 0,
                step: 0,
                block_hash: H256::zero(),
            },
            records: self.reward.clone(),
        })
    }

    fn own_votes(&self) -> Result<Vec<PbftVoteStorageRecord>> {
        Ok(self.own.clone())
    }

    fn two_t_plus_one(
        &self,
        _period: u64,
        _round: u64,
        kind: TwoTPlusOneVotedBlockType,
    ) -> Result<Option<VerifiedVotesTwoTPlusOneVotePayloads>> {
        Ok((kind == TwoTPlusOneVotedBlockType::SoftVotedBlock)
            .then(|| self.soft.clone())
            .flatten())
    }

    fn proposed_block(&self, period: u64, block_hash: H256) -> Option<ProposedBlockEntry> {
        self.proposed
            .clone()
            .filter(|entry| entry.period == period && entry.block_hash == block_hash)
    }

    fn own_pillar_vote(&self) -> Result<Vec<u8>> {
        Ok(self.pillar.clone())
    }
}

fn input() -> MaybeBroadcastVotesInput {
    MaybeBroadcastVotesInput {
        action_id: MaybeBroadcastVotesActionId(7),
        period: 9,
        round: 3,
        round_elapsed_ms: 0,
        period_elapsed_ms: 0,
        current_round_lambda_ms: 100,
        broadcast_lambda_threshold: 2,
        rebroadcast_lambda_threshold: 5,
        counters: VoteBroadcastCounters {
            broadcast_votes: 1,
            rebroadcast_votes: 1,
            broadcast_reward_votes: 1,
            rebroadcast_reward_votes: 1,
        },
    }
}

#[test]
fn cadence_preserves_round_priority_and_strict_thresholds() {
    let mut fact = input();
    fact.round_elapsed_ms = 200;
    assert_eq!(select_cadence(fact).unwrap(), None);

    fact.round_elapsed_ms = 600;
    fact.period_elapsed_ms = 1_000;
    let decision = select_cadence(fact).unwrap().unwrap();
    assert_eq!(decision.scope, BroadcastScope::Round);
    assert!(decision.rebroadcast);
    assert_eq!(decision.next_counters.broadcast_votes, 2);
    assert_eq!(decision.next_counters.rebroadcast_votes, 2);
    assert_eq!(decision.next_counters.broadcast_reward_votes, 1);
}

#[test]
fn cadence_selects_period_broadcast_after_round_paths_miss() {
    let mut fact = input();
    fact.period_elapsed_ms = 300;
    let decision = select_cadence(fact).unwrap().unwrap();
    assert_eq!(decision.scope, BroadcastScope::Period);
    assert!(!decision.rebroadcast);
    assert_eq!(decision.next_counters.broadcast_reward_votes, 2);
}

#[test]
fn cadence_rejects_zero_and_overflow_inputs() {
    let mut fact = input();
    fact.current_round_lambda_ms = 0;
    assert!(select_cadence(fact).is_err());

    fact = input();
    fact.round_elapsed_ms = u64::MAX;
    fact.counters.broadcast_votes = u32::MAX;
    assert!(select_cadence(fact).is_err());
}

fn request(ordinal: u32, family: VoteBroadcastFamily) -> ConsensusVoteTransportRequest {
    ConsensusVoteTransportRequest::VoteBundle {
        request_id: VoteBroadcastRequestId {
            action_id: MaybeBroadcastVotesActionId(7),
            ordinal,
        },
        family,
        canonical_votes_bundle_rlp: vec![0xc0],
        rebroadcast: false,
    }
}

#[test]
fn acknowledgements_must_match_exact_order_identity_and_family() {
    let batch = MaybeBroadcastVotesBatch {
        requests: vec![
            request(1, VoteBroadcastFamily::RewardVotes),
            request(2, VoteBroadcastFamily::SoftVotes),
        ],
        next_counters: input().counters,
    };
    let valid = vec![
        VoteBroadcastAcknowledgement {
            request_id: batch.requests[0].request_id(),
            family: VoteBroadcastFamily::RewardVotes,
            succeeded: true,
            error_code: String::new(),
        },
        VoteBroadcastAcknowledgement {
            request_id: batch.requests[1].request_id(),
            family: VoteBroadcastFamily::SoftVotes,
            succeeded: true,
            error_code: String::new(),
        },
    ];
    assert_eq!(
        validate_maybe_broadcast_votes_acknowledgements(&batch, &valid)
            .unwrap()
            .unwrap()
            .counters,
        input().counters
    );

    let mut stale = valid.clone();
    stale[1].request_id.action_id = MaybeBroadcastVotesActionId(8);
    assert!(validate_maybe_broadcast_votes_acknowledgements(&batch, &stale).is_err());

    let mut failed = valid.clone();
    failed[0].succeeded = false;
    failed[0].error_code = "transport down".to_owned();
    assert_eq!(
        validate_maybe_broadcast_votes_acknowledgements(&batch, &failed).unwrap(),
        None
    );

    assert_eq!(
        validate_maybe_broadcast_votes_acknowledgements(&batch, &valid)
            .unwrap()
            .unwrap()
            .counters,
        input().counters
    );
}

#[test]
fn selected_empty_batch_commits_cadence_without_acknowledgements() {
    let expected = input().counters;
    let batch = MaybeBroadcastVotesBatch {
        requests: Vec::new(),
        next_counters: expected,
    };
    assert_eq!(
        validate_maybe_broadcast_votes_acknowledgements(&batch, &[])
            .unwrap()
            .unwrap()
            .counters,
        expected
    );
}

#[test]
fn round_selection_emits_canonical_families_in_transport_order() {
    let block_hash = H256::from_low_u64_be(9);
    let reward = weighted_vote(block_hash, 9, 3, 3);
    let own = weighted_vote(block_hash, 9, 3, 1);
    let soft = weighted_vote(block_hash, 9, 3, 2);
    let state = FakeState {
        reward: vec![reward],
        own: vec![PbftVoteStorageRecord {
            hash: own.hash,
            vote_rlp: own.vote_rlp,
        }],
        soft: Some(VerifiedVotesTwoTPlusOneVotePayloads {
            block_hash,
            step: 2,
            votes: vec![soft],
        }),
        proposed: Some(ProposedBlockEntry {
            period: 9,
            block_hash,
            block_rlp: vec![0xc0],
            pivot_hash: H256::zero(),
            is_valid: false,
        }),
        pillar: vec![0xc1, 0x01],
    };
    let mut fact = input();
    fact.round_elapsed_ms = 300;
    let batch = select_with_state(&state, fact).unwrap().unwrap();
    assert_eq!(batch.requests.len(), 4);
    assert_eq!(batch.requests[0].family(), VoteBroadcastFamily::RewardVotes);
    assert_eq!(batch.requests[1].family(), VoteBroadcastFamily::OwnVote);
    assert_eq!(
        batch.requests[2].family(),
        VoteBroadcastFamily::OwnPillarVote
    );
    assert_eq!(batch.requests[3].family(), VoteBroadcastFamily::SoftVotes);
    assert!(matches!(
        &batch.requests[1],
        ConsensusVoteTransportRequest::Vote {
            proposed_block_rlp: Some(bytes),
            ..
        } if bytes == &vec![0xc0]
    ));
}
