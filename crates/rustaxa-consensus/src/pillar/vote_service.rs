//! Native pillar vote, bundle, lookup, and finalization application tasks.
//!
//! The service owns every stateful operation and uses generation-bound prepare/apply
//! stages around borrowed FinalChain queries. This module has no CXX dependency.

use crate::FinalChain;
use crate::pillar::chain::{
    PillarBlockFinalizationFact, PillarBlockFinalizationStatus, plan_pillar_block_finalization,
};
use crate::pillar::chain_service::{
    PillarBlockFinalizationPreparation, PillarChainService, PillarChainState, SingleVotePreparation,
};
use crate::pillar::votes::{
    PillarVoteBundlePlanner, PillarVoteFact as ConsensusPillarVoteFact,
    PillarVoteIdentity as ConsensusPillarVoteIdentity,
    PillarVoteInspection as ConsensusPillarVoteInspection,
    PillarVoteRelevanceFact as ConsensusPillarVoteRelevanceFact,
    PillarVoteRelevancePlan as ConsensusPillarVoteRelevancePlan, PillarVotes, VerifiedPillarVote,
    inspect_pillar_vote_from_rlp,
};
use anyhow::{Result, anyhow, ensure};
use ethereum_types::H256;
use rlp::Rlp;
use rustaxa_storage::Storage;
#[cfg(test)]
use rustaxa_types::encode_optimized_pillar_votes_bundle_rlp;
use rustaxa_types::{PillarBlock, PillarVote, decode_optimized_pillar_votes_bundle_rlp};
use std::collections::HashMap;

mod bundle_application;
mod bundle_state;
mod bundle_types;
mod finalization;
mod single_vote_application;
mod single_vote_state;
mod single_vote_types;
mod stored_votes;

use bundle_state::signed_rlp_to_verified_vote;
#[cfg(test)]
use bundle_state::{apply_weighted_rlp_bundle, inspect_pillar_vote_bundle_rlps};
pub use bundle_types::{
    PillarVoteBundleApplyPlan, PillarVoteBundleWithFinalChainPlan,
    PillarVoteWeightedBundleApplyInput, PillarVoteWeightedBundlePreparePlan,
    PillarVoteWeightedRlpPayload, PillarVotesPayloadLookup,
};
use bundle_types::{
    PillarVoteBundleInspectionPlan, WeightedRlpBundlePlan, WeightedRlpBundlePlanWork,
};
pub use finalization::{
    PillarBlockFinalizationAcknowledgeRequest, PillarBlockFinalizationAcknowledgeResult,
    PillarBlockFinalizationPrepareResult, PillarBlockFinalizationRequest,
};
#[cfg(test)]
use single_vote_state::{
    apply_prepared_single_vote_admission, prepare_single_vote_admission,
    single_admission_apply_plan,
};
pub use single_vote_types::{
    PillarConsensusThresholdLookup, PillarVoteInspection, PillarVoteRecord,
    PillarVoteRelevancePlan, PillarVoteRlpPayload, PillarVoteRuntimeRelevanceContext,
    PillarVoteSingleAdmissionApplyInput, PillarVoteSingleAdmissionApplyPlan,
    PillarVoteSingleAdmissionContext, PillarVoteSingleAdmissionPreparePlan,
    PillarVoteSingleAdmissionValidationPlan, PillarVoteSingleAdmissionWithFinalChainPlan,
};

const PILLAR_VOTE_BUNDLE_STATUS_VALID: u8 = 0;

const PILLAR_VOTE_BUNDLE_STATUS_EMPTY: u8 = 1;

const PILLAR_VOTE_BUNDLE_STATUS_PREVALIDATION_FAILED: u8 = 4;

const PILLAR_VOTE_BUNDLE_STATUS_ZERO_WEIGHT: u8 = 5;

const PILLAR_VOTE_BUNDLE_STATUS_STALE_ANCHOR: u8 = 9;

const PILLAR_VOTE_STATUS_VALID: u8 = 0;

const PILLAR_VOTE_STATUS_NOT_UNIQUE: u8 = 5;

const PILLAR_VOTE_STATUS_SIGNATURE_INVALID: u8 = 6;

const PILLAR_VOTE_STATUS_NOT_ELIGIBLE: u8 = 7;

const PILLAR_VOTE_STATUS_FUTURE_PERIOD: u8 = 8;

const PILLAR_VOTE_STATUS_INSPECTION_FAILURE: u8 = 9;

const PILLAR_VOTE_STATUS_STALE_ANCHOR: u8 = 10;

const PILLAR_VOTE_STATUS_MISSING_PREPARATION: u8 = 11;

/// Maximum unresolved single-vote preparations retained for one anchor generation.
///
/// Once full, insertion deterministically evicts the lowest canonical vote
/// hash. Core apply of an evicted token returns missing-preparation status; the
/// caller boundary must preserve external-vs-trusted provenance when deciding
/// whether a new preparation is permitted.
const MAX_SINGLE_VOTE_PREPARATIONS: usize = 4_096;

const PILLAR_VOTE_STATUS_UNKNOWN: u8 = 255;

pub fn pillar_vote_inspect(vote_rlp: &[u8]) -> Result<PillarVoteInspection> {
    Ok(inspect_pillar_vote_from_rlp(vote_rlp)?.into())
}

impl From<ConsensusPillarVoteInspection> for PillarVoteInspection {
    fn from(value: ConsensusPillarVoteInspection) -> Self {
        Self {
            status: u8::from(!value.signature_valid),
            period: value.period,
            block_hash: value.block_hash.into(),
            vote_hash: value.vote_hash.into(),
            voter: value.voter.into(),
            signature_valid: value.signature_valid,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pillar::chain::{
        save_current_pillar_block_data_storage, save_finalized_pillar_block_storage,
    };
    use ethereum_types::H160;
    use rustaxa_storage::Config;
    use rustaxa_types::CurrentPillarBlockDataDb;
    use std::path::PathBuf;
    use std::sync::Arc;

    fn temp_storage(name: &str) -> Arc<Storage> {
        let path: PathBuf = crate::test_paths::new_path(name);
        Arc::new(Storage::new(Config::new(path)).expect("storage opens"))
    }

    fn block(period: u64) -> PillarBlock {
        PillarBlock {
            period,
            state_root: H256::from_low_u64_be(1),
            previous_pillar_block_hash: H256::from_low_u64_be(2),
            bridge_root: H256::from_low_u64_be(3),
            epoch: 4.into(),
            validator_vote_count_changes: Vec::new(),
        }
    }

    #[test]
    fn readiness_precedes_vote_decoding_and_ready_malformed_votes_are_unknown() {
        let service = PillarChainService::restore(temp_storage("pillar_vote_readiness"))
            .expect("restore service");
        let context = PillarVoteRuntimeRelevanceContext {
            first_pillar_block_period: 1,
            pillar_blocks_interval: 10,
        };
        assert_eq!(
            service
                .pbft_service_pillar_plan_vote_relevance(vec![0xff], context)
                .expect_err("pending service rejects before decoding")
                .to_string(),
            "PBFT_SERVICE_PILLAR_UNAVAILABLE"
        );

        service.complete_bootstrap().expect("complete bootstrap");
        assert_eq!(
            service
                .pbft_service_pillar_plan_vote_relevance(vec![0xff], context)
                .expect("malformed ready vote maps to status"),
            PillarVoteRelevancePlan {
                status: PILLAR_VOTE_STATUS_UNKNOWN,
                is_relevant: false,
            }
        );
    }

    #[test]
    fn positive_external_validator_fact_completes_validation_without_final_chain() {
        let service = PillarChainService::restore(temp_storage("pillar_vote_external_fact"))
            .expect("restore service");
        let validation = service
            .pbft_service_pillar_validate_prepared_single_vote_external_facts(
                PillarVoteSingleAdmissionPreparePlan {
                    status: PILLAR_VOTE_STATUS_VALID,
                    can_query_dpos: true,
                    needs_threshold: true,
                    period: 42,
                    block_hash: [2; 32],
                    vote_hash: [3; 32],
                    voter: [4; 20],
                    anchor_generation: 7,
                    has_current_anchor: true,
                    current_period: 41,
                    current_hash: [2; 32],
                },
                9,
            )
            .expect("positive fact validates without native FinalChain");
        assert_eq!(validation.status, PILLAR_VOTE_STATUS_VALID);
        assert_eq!(validation.period, 42);
        assert_eq!(validation.voter, [4; 20]);
    }

    #[test]
    fn single_vote_preparation_registry_stays_generation_bound_and_capped() {
        let service = PillarChainService::restore(temp_storage("pillar_vote_preparation_cap"))
            .expect("restore service");
        let state = service.lock(false).expect("lock state");
        for value in 0..=MAX_SINGLE_VOTE_PREPARATIONS as u64 {
            state
                .retain_single_vote_preparation(
                    H256::from_low_u64_be(value),
                    SingleVotePreparation {
                        vote_rlp: vec![value as u8],
                        anchor_generation: 0,
                        period: 1,
                        block_hash: H256::from_low_u64_be(1),
                        voter: H160::from_low_u64_be(value),
                        needs_threshold: false,
                        current_anchor: None,
                        first_pillar_block_period: 0,
                        pillar_blocks_interval: 0,
                        trusted_local_or_restore: true,
                    },
                )
                .expect("retain preparation");
        }
        let registry = state
            .single_vote_preparations
            .lock()
            .expect("preparation registry");
        assert_eq!(registry.entries.len(), MAX_SINGLE_VOTE_PREPARATIONS);
        assert!(!registry.entries.contains_key(&H256::zero()));
        assert!(
            registry
                .entries
                .contains_key(&H256::from_low_u64_be(MAX_SINGLE_VOTE_PREPARATIONS as u64))
        );
    }

    #[test]
    fn already_finalized_precedes_missing_live_votes_and_allocates_no_token() {
        let storage = temp_storage("pillar_vote_already_finalized");
        let block = block(10);
        let current = CurrentPillarBlockDataDb {
            pillar_block: block.clone(),
            vote_counts: Vec::new(),
        }
        .encode_rlp();
        save_current_pillar_block_data_storage(storage.as_ref(), &current)
            .expect("save current pillar data");
        save_finalized_pillar_block_storage(storage.as_ref(), block.period, &block.encode_rlp())
            .expect("save finalized block");
        let service = PillarChainService::restore(storage).expect("restore service");
        service.complete_bootstrap().expect("complete bootstrap");

        let result = service
            .pbft_service_pillar_prepare_finalized_block_for_pbft(PillarBlockFinalizationRequest {
                requested_pillar_block_hash: block.hash().into(),
            })
            .expect("prepare already finalized");
        assert_eq!(
            result.status,
            PillarBlockFinalizationStatus::AlreadyFinalized.as_u8()
        );
        assert!(!result.success);
        assert_eq!(result.preparation_token, 0);
        assert!(!result.has_prepared_pillar_block);
    }
}

#[cfg(test)]
mod protocol_tests;
