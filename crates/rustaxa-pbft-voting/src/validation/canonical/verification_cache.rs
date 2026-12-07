//! Retains a fixed number of successful strict VRF outputs.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use super::{PbftCanonicalVoteInspection, VRF_OUTPUT_BYTES, VRF_PROOF_BYTES, VRF_PUBLIC_KEY_BYTES};

const MAX_ENTRIES: usize = 1_024;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(super) struct StrictVrfVerificationInput {
    key: [u8; VRF_PUBLIC_KEY_BYTES],
    proof: [u8; VRF_PROOF_BYTES],
    period: u64,
    round: u64,
    step: u64,
}

impl StrictVrfVerificationInput {
    pub(super) fn new(vote: &PbftCanonicalVoteInspection, key: [u8; VRF_PUBLIC_KEY_BYTES]) -> Self {
        Self {
            key,
            proof: vote.vrf_proof,
            period: vote.period,
            round: vote.round,
            step: vote.step,
        }
    }
}

#[derive(Default)]
struct CacheEntries {
    outputs: HashMap<StrictVrfVerificationInput, [u8; VRF_OUTPUT_BYTES]>,
    insertion_order: VecDeque<StrictVrfVerificationInput>,
}

/// Reuses exact strict VRF proof results from accepted PBFT vote validation.
/// The cache has a fixed capacity and evicts the oldest insertion first.
#[derive(Default)]
pub struct StrictVrfVerificationCache(Mutex<CacheEntries>);

impl StrictVrfVerificationCache {
    pub(super) fn get(&self, input: &StrictVrfVerificationInput) -> Option<[u8; VRF_OUTPUT_BYTES]> {
        self.0.lock().ok()?.outputs.get(input).copied()
    }

    pub(super) fn insert(&self, input: StrictVrfVerificationInput, output: [u8; VRF_OUTPUT_BYTES]) {
        let Ok(mut entries) = self.0.lock() else {
            return;
        };
        if entries.outputs.contains_key(&input) {
            return;
        }
        if entries.outputs.len() == MAX_ENTRIES
            && let Some(oldest) = entries.insertion_order.pop_front()
        {
            entries.outputs.remove(&oldest);
        }

        entries.insertion_order.push_back(input);
        entries.outputs.insert(input, output);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_keys::{NODE_SECRET, VRF_SECRET};
    use crate::validation::{
        InspectedPbftVote, PbftCanonicalVoteValidation, PbftVoteValidationExternalFacts,
        PbftVoteValidationStatus, StrictVrfVerification, legacy_pbft_vote_signing_hash,
        legacy_vrf_message_rlp,
    };
    use ethereum_types::H256;
    use k256::ecdsa::SigningKey;
    use k256::ecdsa::signature::hazmat::PrehashSigner;
    use rlp::RlpStream;
    use rustaxa_vdf::vrf;

    fn validation_facts() -> PbftVoteValidationExternalFacts {
        PbftVoteValidationExternalFacts {
            voter_dpos_ready: true,
            voter_dpos_vote_count: 70,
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

    fn signed_vote(period: u64, round: u64, step: u64, proof: &[u8], block: u8) -> Vec<u8> {
        let mut sortition = RlpStream::new_list(4);
        sortition.append(&period);
        sortition.append(&round);
        sortition.append(&step);
        sortition.append(&proof);
        let sortition = sortition.out().to_vec();
        let block = H256::repeat_byte(block);
        let digest = legacy_pbft_vote_signing_hash(block, &sortition);
        let key = SigningKey::from_slice(&NODE_SECRET).unwrap();
        let (signature, recovery_id) = key.sign_prehash(digest.as_bytes()).unwrap();
        let mut signature = signature.to_bytes().to_vec();
        signature.push(recovery_id.to_byte());

        let mut vote = RlpStream::new_list(3);
        vote.append(&block);
        vote.append(&sortition);
        vote.append(&signature);
        vote.out().to_vec()
    }

    fn checked_vote(
        cache: &StrictVrfVerificationCache,
        vote: &[u8],
        facts: PbftVoteValidationExternalFacts,
        expected: Option<StrictVrfVerification>,
    ) -> PbftCanonicalVoteValidation {
        let mut event = None;
        let result = InspectedPbftVote::from_rlp(vote)
            .unwrap()
            .validate_with_strict_vrf_cache(facts, Some(cache), |work| event = Some(work))
            .unwrap();
        assert_eq!(event, expected);
        let control = InspectedPbftVote::from_rlp(vote)
            .unwrap()
            .validate(facts)
            .unwrap();
        assert_eq!(result, control);
        result
    }

    #[test]
    fn strict_vrf_observer_counts_only_new_verifications() {
        let facts = validation_facts();
        let proof = vrf::prove(&VRF_SECRET, &legacy_vrf_message_rlp(13, 4, 3)).unwrap();
        let vote = signed_vote(13, 4, 3, &proof, 0x20);
        let mut inspected = InspectedPbftVote::from_rlp(&vote).unwrap();
        let mut calls = 0;
        let first = inspected
            .validate_observing_strict_vrf(facts, || calls += 1)
            .unwrap();
        let second = inspected
            .validate_observing_strict_vrf(facts, || calls += 1)
            .unwrap();
        assert!(first.accepted);
        assert_eq!(first, second);
        assert_eq!(calls, 1);
    }

    #[test]
    fn compares_cached_strict_output_with_fresh_validation() {
        use StrictVrfVerification::{CacheHit, Invoked};

        let cache = StrictVrfVerificationCache::default();
        let facts = validation_facts();
        let proof = vrf::prove(&VRF_SECRET, &legacy_vrf_message_rlp(13, 4, 3)).unwrap();
        let other_proof = vrf::prove(&VRF_SECRET, &legacy_vrf_message_rlp(13, 5, 3)).unwrap();
        let vote = signed_vote(13, 4, 3, &proof, 0x20);
        let first = checked_vote(&cache, &vote, facts, Some(Invoked));
        assert!(first.accepted);
        assert_eq!(first.calculated_weight, 70);
        checked_vote(&cache, &vote, facts, Some(CacheHit));

        let other_block = signed_vote(13, 4, 3, &proof, 0x21);
        let changed_stake = PbftVoteValidationExternalFacts {
            voter_dpos_vote_count: 30,
            ..facts
        };
        let second = checked_vote(&cache, &other_block, changed_stake, Some(CacheHit));
        assert!(second.accepted);
        assert_eq!(second.calculated_weight, 30);
        assert_ne!(first.vote_hash, second.vote_hash);

        let (wrong_key, _) = vrf::keypair_from_seed(&[0x21; 32]).unwrap();
        let invalid_cases = [
            (
                vote.clone(),
                PbftVoteValidationExternalFacts {
                    vrf_public_key: wrong_key,
                    ..facts
                },
            ),
            (signed_vote(13, 4, 3, &other_proof, 0x20), facts),
            (signed_vote(14, 4, 3, &proof, 0x20), facts),
            (signed_vote(13, 5, 3, &proof, 0x20), facts),
            (signed_vote(13, 4, 4, &proof, 0x20), facts),
        ];
        for (invalid, facts) in invalid_cases {
            let compatibility = PbftVoteValidationExternalFacts {
                strict_vrf: false,
                ..facts
            };
            assert!(checked_vote(&cache, &invalid, compatibility, None).accepted);
            let preverified = PbftVoteValidationExternalFacts {
                has_preverified_weight: true,
                preverified_weight: 21,
                ..facts
            };
            assert!(checked_vote(&cache, &invalid, preverified, None).accepted);
            for _ in 0..2 {
                let strict = checked_vote(&cache, &invalid, facts, Some(Invoked));
                assert_eq!(strict.status, PbftVoteValidationStatus::InvalidVrfProof);
            }
        }

        for updated in [
            PbftVoteValidationExternalFacts {
                voter_dpos_vote_count: 0,
                ..facts
            },
            PbftVoteValidationExternalFacts {
                future_dpos_state: true,
                ..facts
            },
            PbftVoteValidationExternalFacts {
                has_vrf_key: false,
                ..facts
            },
        ] {
            assert!(checked_vote(&cache, &vote, updated, None).rejected);
        }
    }

    #[test]
    fn retains_accepted_proofs_in_a_bounded_cache() {
        use StrictVrfVerification::{CacheHit, Invoked};

        let cache = StrictVrfVerificationCache::default();
        let facts = validation_facts();
        let proof = vrf::prove(&VRF_SECRET, &legacy_vrf_message_rlp(13, 4, 3)).unwrap();
        let vote = signed_vote(13, 4, 3, &proof, 0x20);
        let pending = PbftVoteValidationExternalFacts {
            total_dpos_ready: false,
            ..facts
        };
        let result = checked_vote(&cache, &vote, pending, Some(Invoked));
        assert_eq!(result.status, PbftVoteValidationStatus::Pending);
        let result = checked_vote(&cache, &vote, facts, Some(Invoked));
        assert!(result.accepted);

        let inspection = crate::validation::inspect_canonical_pbft_vote(&vote).unwrap();
        let first = StrictVrfVerificationInput::new(&inspection, facts.vrf_public_key);
        for sequence in 0..MAX_ENTRIES - 1 {
            cache.insert(
                StrictVrfVerificationInput {
                    period: first.period + sequence as u64 + 1,
                    ..first
                },
                result.vrf_output,
            );
        }
        checked_vote(&cache, &vote, facts, Some(CacheHit));
        cache.insert(
            StrictVrfVerificationInput {
                period: first.period + MAX_ENTRIES as u64,
                ..first
            },
            result.vrf_output,
        );
        assert!(cache.get(&first).is_none());
        assert_eq!(cache.0.lock().unwrap().outputs.len(), MAX_ENTRIES);
        checked_vote(&cache, &vote, facts, Some(Invoked));
        assert_eq!(cache.0.lock().unwrap().insertion_order.len(), MAX_ENTRIES);
    }
}
