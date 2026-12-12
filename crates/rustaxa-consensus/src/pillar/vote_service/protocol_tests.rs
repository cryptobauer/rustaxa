//! Signed pillar vote and storage fixtures for admission and finalization tests.

mod bundle;
mod finalization;
mod relevance;
mod single_admission;
mod vote_registry;

use super::*;
use k256::ecdsa::signature::hazmat::PrehashSigner;

use ethereum_types::H160;

use k256::ecdsa::SigningKey;

use rlp::RlpStream;

use rustaxa_storage::Config;

use rustaxa_types::CurrentPillarBlockDataDb;

use std::path::PathBuf;

use std::sync::Arc;

struct TestStorage(Arc<Storage>);

fn create_storage(path: &str) -> Result<TestStorage> {
    Ok(TestStorage(Arc::new(Storage::new(Config::new(
        path.into(),
    ))?)))
}

struct TestPillarStorage(Arc<Storage>);

impl TestPillarStorage {
    fn pillar_chain_storage_apply_finalized_block(
        &self,
        period: u64,
        block_rlp: Vec<u8>,
    ) -> Result<()> {
        crate::pillar::chain::save_finalized_pillar_block_storage(
            self.0.as_ref(),
            period,
            &block_rlp,
        )
    }

    fn pillar_chain_storage_load_block(&self, period: u64) -> Result<Vec<u8>> {
        Ok(self.0.pillar().rlp(period)?.unwrap_or_default())
    }
}

fn create_pillar_chain_storage(storage: &TestStorage) -> TestPillarStorage {
    TestPillarStorage(storage.0.clone())
}

struct TestRuntime {
    pillar: PillarChainService,
}

fn create_pillar_test_service_from_storage(storage: &TestStorage) -> Result<TestRuntime> {
    let pillar = PillarChainService::restore(storage.0.clone())?;
    pillar.complete_bootstrap()?;
    Ok(TestRuntime { pillar })
}

impl TestRuntime {
    fn pbft_service_pillar_apply_current_block_data(&self, data_rlp: Vec<u8>) -> Result<()> {
        let generation = self.pillar.sample_anchor_generation()?;
        self.pillar
            .apply_planned_current_block_data(data_rlp, generation)
    }

    fn pbft_service_pillar_prepare_single_vote_admission(
        &self,
        vote_rlp: Vec<u8>,
        context: PillarVoteSingleAdmissionContext,
    ) -> Result<PillarVoteSingleAdmissionPreparePlan> {
        self.pillar
            .pbft_service_pillar_prepare_single_vote_admission(vote_rlp, context)
    }

    fn pbft_service_pillar_prepare_trusted_single_vote_admission(
        &self,
        vote_rlp: Vec<u8>,
    ) -> Result<PillarVoteSingleAdmissionPreparePlan> {
        self.pillar
            .pbft_service_pillar_prepare_trusted_single_vote_admission(vote_rlp)
    }

    fn pbft_service_pillar_apply_prepared_single_vote_admission(
        &self,
        input: PillarVoteSingleAdmissionApplyInput,
    ) -> Result<PillarVoteSingleAdmissionApplyPlan> {
        self.pillar
            .pbft_service_pillar_apply_prepared_single_vote_admission(input)
    }

    fn pbft_service_pillar_prepare_weighted_rlp_bundle(
        &self,
        vote_rlps: Vec<PillarVoteRlpPayload>,
        period: u64,
    ) -> Result<PillarVoteWeightedBundlePreparePlan> {
        self.pillar
            .pbft_service_pillar_prepare_weighted_rlp_bundle(vote_rlps, period)
    }

    fn pbft_service_pillar_apply_weighted_rlp_bundle(
        &self,
        input: PillarVoteWeightedBundleApplyInput,
    ) -> Result<PillarVoteBundleApplyPlan> {
        self.pillar
            .pbft_service_pillar_apply_weighted_rlp_bundle(input)
    }

    fn pbft_service_pillar_plan_vote_relevance(
        &self,
        vote_rlp: Vec<u8>,
        context: PillarVoteRuntimeRelevanceContext,
    ) -> Result<PillarVoteRelevancePlan> {
        self.pillar
            .pbft_service_pillar_plan_vote_relevance(vote_rlp, context)
    }

    fn pbft_service_pillar_get_verified_vote_payloads(
        &self,
        period: u64,
        block_hash: &[u8; 32],
        above_threshold: bool,
    ) -> Result<PillarVotesPayloadLookup> {
        self.pillar.pbft_service_pillar_get_verified_vote_payloads(
            period,
            block_hash,
            above_threshold,
        )
    }

    fn pbft_service_pillar_prepare_finalized_block_for_pbft(
        &self,
        request: PillarBlockFinalizationRequest,
    ) -> Result<PillarBlockFinalizationPrepareResult> {
        self.pillar
            .pbft_service_pillar_prepare_finalized_block_for_pbft(request)
    }

    fn pbft_service_pillar_ack_finalize_block_for_pbft(
        &self,
        request: PillarBlockFinalizationAcknowledgeRequest,
    ) -> Result<PillarBlockFinalizationAcknowledgeResult> {
        self.pillar
            .pbft_service_pillar_ack_finalize_block_for_pbft(request)
    }

    fn pbft_service_pillar_latest_finalized_block_rlp(&self) -> Result<Vec<u8>> {
        self.pillar.latest_finalized_block_rlp()
    }
}

struct PillarVotesTestFixture(PillarVotes, HashMap<H256, SingleVotePreparation>);

fn create_pillar_votes_index() -> Box<PillarVotesTestFixture> {
    Box::new(PillarVotesTestFixture(PillarVotes::new(), HashMap::new()))
}

impl PillarVotesTestFixture {
    fn pillar_votes_prepare_single_vote_admission(
        &mut self,
        vote_rlp: Vec<u8>,
        context: PillarVoteSingleAdmissionContext,
    ) -> Result<PillarVoteSingleAdmissionPreparePlan> {
        let retained = vote_rlp.clone();
        let plan = prepare_single_vote_admission(&self.0, None, 0, vote_rlp, Some(&context))?;
        if plan.can_query_dpos {
            self.1.insert(
                H256::from(plan.vote_hash),
                SingleVotePreparation {
                    vote_rlp: retained,
                    anchor_generation: 0,
                    period: plan.period,
                    block_hash: H256::from(plan.block_hash),
                    voter: H160::from(plan.voter),
                    needs_threshold: plan.needs_threshold,
                    current_anchor: None,
                    first_pillar_block_period: context.first_pillar_block_period,
                    pillar_blocks_interval: context.pillar_blocks_interval,
                    trusted_local_or_restore: false,
                },
            );
        }
        Ok(plan)
    }

    fn pillar_votes_prepare_trusted_single_vote_admission(
        &mut self,
        vote_rlp: Vec<u8>,
    ) -> Result<PillarVoteSingleAdmissionPreparePlan> {
        let retained = vote_rlp.clone();
        let plan = prepare_single_vote_admission(&self.0, None, 0, vote_rlp, None)?;
        if plan.can_query_dpos {
            self.1.insert(
                H256::from(plan.vote_hash),
                SingleVotePreparation {
                    vote_rlp: retained,
                    anchor_generation: 0,
                    period: plan.period,
                    block_hash: H256::from(plan.block_hash),
                    voter: H160::from(plan.voter),
                    needs_threshold: plan.needs_threshold,
                    current_anchor: None,
                    first_pillar_block_period: 0,
                    pillar_blocks_interval: 0,
                    trusted_local_or_restore: true,
                },
            );
        }
        Ok(plan)
    }

    fn pillar_votes_apply_prepared_single_vote_admission(
        &mut self,
        input: PillarVoteSingleAdmissionApplyInput,
    ) -> Result<PillarVoteSingleAdmissionApplyPlan> {
        let Some(preparation) = self.1.remove(&H256::from(input.vote_hash)) else {
            return Ok(single_admission_apply_plan(
                PILLAR_VOTE_STATUS_MISSING_PREPARATION,
            ));
        };
        apply_prepared_single_vote_admission(&mut self.0, preparation.vote_rlp, input)
    }

    fn pillar_votes_apply_weighted_rlp_bundle(
        &mut self,
        votes: Vec<PillarVoteWeightedRlpPayload>,
        expected_period: u64,
        expected_block_hash: &[u8; 32],
        threshold: u64,
    ) -> Result<PillarVoteBundleApplyPlan> {
        apply_weighted_rlp_bundle(
            &mut self.0,
            votes,
            expected_period,
            expected_block_hash,
            threshold,
        )
    }

    fn pillar_votes_get_verified_vote_payloads(
        &self,
        period: u64,
        block_hash: &[u8; 32],
        above_threshold: bool,
    ) -> PillarVotesPayloadLookup {
        self.0
            .get_verified_votes(period, H256::from(*block_hash), above_threshold)
            .into()
    }

    fn pillar_votes_cleanup_votes_by_period(&mut self, min_period: u64) {
        self.0.erase_votes(min_period);
    }
}

struct PillarVotePayload {
    vote_hash: [u8; 32],
    block_hash: [u8; 32],
    voter: [u8; 20],
    period: u64,
    weight: u64,
    vote_rlp: Vec<u8>,
}

fn payload_to_vote(value: PillarVotePayload) -> Result<VerifiedPillarVote> {
    let vote = PillarVote::decode_rlp(&value.vote_rlp)?;
    ensure!(
        value.period == vote.period,
        "pillar vote payload period mismatch"
    );
    ensure!(
        H256::from(value.block_hash) == vote.block_hash,
        "pillar vote payload block hash mismatch"
    );
    ensure!(
        H256::from(value.vote_hash) == vote.hash(true),
        "pillar vote payload hash mismatch"
    );
    VerifiedPillarVote::from_parts(
        vote,
        H256::from(value.vote_hash),
        H160::from(value.voter),
        value.weight,
    )
}

#[derive(Clone, Copy)]
struct PillarVoteRelevanceFact {
    vote_period: u64,
    vote_block_hash: [u8; 32],
    has_current_pillar_block: bool,
    current_pillar_block_period: u64,
    current_pillar_block_hash: [u8; 32],
    first_pillar_block_period: u64,
    pillar_blocks_interval: u64,
    vote_already_known: bool,
}

fn plan_pillar_vote_relevance(value: PillarVoteRelevanceFact) -> Result<PillarVoteRelevancePlan> {
    Ok(
        crate::pillar::votes::plan_pillar_vote_relevance(ConsensusPillarVoteRelevanceFact {
            vote_period: value.vote_period,
            vote_block_hash: H256::from(value.vote_block_hash),
            current_pillar_block_period: value
                .has_current_pillar_block
                .then_some(value.current_pillar_block_period),
            current_pillar_block_hash: value
                .has_current_pillar_block
                .then_some(H256::from(value.current_pillar_block_hash)),
            first_pillar_block_period: value.first_pillar_block_period,
            pillar_blocks_interval: value.pillar_blocks_interval,
            vote_already_known: value.vote_already_known,
        })?
        .into(),
    )
}

fn unique_temp_dir(name: &str) -> PathBuf {
    crate::test_paths::new_path(name)
}

fn signature(seed: u8) -> [u8; 65] {
    let mut signature = [seed; 65];
    signature[64] = seed & 1;
    signature
}

fn vote(period: u64, block: u64, voter: u64, seed: u8, weight: u64) -> PillarVotePayload {
    let vote = PillarVote {
        period,
        block_hash: H256::from_low_u64_be(block),
        signature: signature(seed),
    };
    PillarVotePayload {
        vote_hash: vote.hash(true).into(),
        block_hash: vote.block_hash.into(),
        voter: [voter as u8; 20],
        period,
        weight,
        vote_rlp: vote.encode_rlp(),
    }
}

fn clone_payload(value: &PillarVotePayload) -> PillarVotePayload {
    PillarVotePayload {
        vote_hash: value.vote_hash,
        block_hash: value.block_hash,
        voter: value.voter,
        period: value.period,
        weight: value.weight,
        vote_rlp: value.vote_rlp.clone(),
    }
}

fn keccak256(data: &[u8]) -> H256 {
    use tiny_keccak::{Hasher, Keccak};

    let mut output = [0u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(data);
    hasher.finalize(&mut output);
    H256::from(output)
}

fn signed_vote(seed: u8, period: u64, block: u64) -> (PillarVote, [u8; 20]) {
    let signing_key = SigningKey::from_slice(&[seed; 32]).unwrap();
    signed_vote_with_key(&signing_key, period, block)
}

fn signed_vote_with_key(
    signing_key: &SigningKey,
    period: u64,
    block: u64,
) -> (PillarVote, [u8; 20]) {
    signed_vote_with_key_and_hash(signing_key, period, H256::from_low_u64_be(block))
}

fn signed_vote_with_key_and_hash(
    signing_key: &SigningKey,
    period: u64,
    block_hash: H256,
) -> (PillarVote, [u8; 20]) {
    let mut vote = PillarVote {
        period,
        block_hash,
        signature: [0u8; 65],
    };
    let unsigned_hash = vote.hash(false);
    let (signature, recovery_id) = signing_key.sign_prehash(unsigned_hash.as_bytes()).unwrap();
    let signature_bytes_fixed = signature.to_bytes();
    let mut signature_bytes = [0u8; 65];
    signature_bytes[..64].copy_from_slice(&signature_bytes_fixed);
    signature_bytes[64] = recovery_id.to_byte();
    vote.signature = signature_bytes;

    let voter = {
        let verifying_key = signing_key.verifying_key();
        let public_key = verifying_key.to_sec1_point(false);
        let public_key_hash = keccak256(&public_key.as_bytes()[1..]);
        public_key_hash.as_bytes()[12..].try_into().unwrap()
    };

    (vote, voter)
}

fn current_data(period: u64) -> (PillarBlock, Vec<u8>) {
    let block = PillarBlock {
        period,
        state_root: H256::from_low_u64_be(1),
        previous_pillar_block_hash: H256::from_low_u64_be(2),
        bridge_root: H256::from_low_u64_be(3),
        epoch: 4.into(),
        validator_vote_count_changes: Vec::new(),
    };
    let bytes = CurrentPillarBlockDataDb {
        pillar_block: block.clone(),
        vote_counts: Vec::new(),
    }
    .encode_rlp();
    (block, bytes)
}

fn period_data_with_pillar_votes(votes: &[PillarVote]) -> Vec<u8> {
    let votes_bundle = encode_optimized_pillar_votes_bundle_rlp(votes).unwrap();
    let mut period_data = RlpStream::new_list(5);
    period_data.append_empty_data();
    period_data.append_empty_data();
    period_data.append_empty_data();
    period_data.begin_list(0);
    period_data.append_raw(&votes_bundle, 1);
    period_data.out().to_vec()
}

fn single_admission_context(_block_hash: H256) -> PillarVoteSingleAdmissionContext {
    PillarVoteSingleAdmissionContext {
        first_pillar_block_period: 41,
        pillar_blocks_interval: 10,
    }
}
