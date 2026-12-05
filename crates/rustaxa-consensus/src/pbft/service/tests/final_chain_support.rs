//! Provides FinalChain state, validators, and signed vote fixtures.

use super::*;
use k256::ecdsa::signature::hazmat::PrehashSigner;

pub(super) fn voter_from_secret(secret: &[u8; 32]) -> [u8; 20] {
    let key = SigningKey::from_slice(secret).unwrap();
    let public_key = key.verifying_key().to_sec1_point(false);
    let mut output = [0_u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(&public_key.as_bytes()[1..]);
    hasher.finalize(&mut output);
    output[12..].try_into().unwrap()
}

pub(super) fn signed_pillar_vote(
    secret: [u8; 32],
    period: u64,
    block_hash: H256,
) -> (PillarVote, [u8; 20]) {
    let key = SigningKey::from_slice(&secret).unwrap();
    let mut vote = PillarVote {
        period,
        block_hash,
        signature: [0; 65],
    };
    let (signature, recovery_id) = key.sign_prehash(vote.hash(false).as_bytes()).unwrap();
    vote.signature[..64].copy_from_slice(&signature.to_bytes());
    vote.signature[64] = recovery_id.to_byte();
    (vote, voter_from_secret(&secret))
}

pub(super) fn pillar_current_data(period: u64) -> (PillarBlock, Vec<u8>) {
    let block = PillarBlock {
        period,
        state_root: H256::from_low_u64_be(1),
        previous_pillar_block_hash: H256::from_low_u64_be(2),
        bridge_root: H256::from_low_u64_be(3),
        epoch: 4.into(),
        validator_vote_count_changes: Vec::new(),
    };
    let rlp = CurrentPillarBlockDataDb {
        pillar_block: block.clone(),
        vote_counts: Vec::new(),
    }
    .encode_rlp();
    (block, rlp)
}

pub(super) fn final_chain_with_pillar_voters(
    storage: Arc<Storage>,
    voters: &[[u8; 20]],
) -> FinalChain {
    final_chain_with_pillar_voters_and_delay(storage, voters, 0)
}

pub(super) fn final_chain_with_pillar_voters_and_delay(
    storage: Arc<Storage>,
    voters: &[[u8; 20]],
    delegation_delay: u64,
) -> FinalChain {
    use rustaxa_types::{
        DposTokenAmount, GenesisDposConfig, GenesisValidator, GenesisValidatorMetadata,
    };

    let stake = U256::from(5_000u64).to_big_endian().to_vec();
    FinalChain::new(
        storage,
        0.into(),
        0,
        Vec::new(),
        voters
            .iter()
            .map(|address| GenesisValidator {
                address: *address,
                vrf_key: [address[0]; 32],
                total_stake: stake.clone(),
                delegations: vec![(*address, stake.clone())],
                metadata: GenesisValidatorMetadata {
                    owner: *address,
                    commission: 0,
                    description: String::new(),
                    endpoint: String::new(),
                },
            })
            .collect(),
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
            validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
            minimum_deposit: DposTokenAmount::zero(),
            commission_change_delta: 0,
            commission_change_frequency: 0,
            delegation_delay,
            dag_vdf_sortition_total_vote_count_until_period: 0.into(),
        },
    )
    .unwrap()
}

pub(super) fn final_chain_with_vote_validator(
    storage: Arc<Storage>,
    voter: [u8; 20],
    vrf_key: [u8; 32],
    stake: u64,
) -> FinalChain {
    final_chain_with_vote_validator_and_delay(storage, voter, vrf_key, stake, 0)
}

pub(super) fn final_chain_with_vote_validator_and_delay(
    storage: Arc<Storage>,
    voter: [u8; 20],
    vrf_key: [u8; 32],
    stake: u64,
    delegation_delay: u64,
) -> FinalChain {
    final_chain_with_vote_validators_and_delay(
        storage,
        &[(voter, vrf_key, stake)],
        delegation_delay,
    )
}

pub(super) fn final_chain_with_vote_validators_and_delay(
    storage: Arc<Storage>,
    validators: &[([u8; 20], [u8; 32], u64)],
    delegation_delay: u64,
) -> FinalChain {
    use rustaxa_types::{
        DposTokenAmount, GenesisDposConfig, GenesisValidator, GenesisValidatorMetadata,
    };

    FinalChain::new(
        storage,
        0.into(),
        0,
        Vec::new(),
        validators
            .iter()
            .map(|(voter, vrf_key, stake)| {
                let stake = U256::from(*stake).to_big_endian().to_vec();
                GenesisValidator {
                    address: *voter,
                    vrf_key: *vrf_key,
                    total_stake: stake.clone(),
                    delegations: vec![(*voter, stake)],
                    metadata: GenesisValidatorMetadata {
                        owner: *voter,
                        commission: 0,
                        description: String::new(),
                        endpoint: String::new(),
                    },
                }
            })
            .collect(),
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
            validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
            minimum_deposit: DposTokenAmount::zero(),
            commission_change_delta: 0,
            commission_change_frequency: 0,
            delegation_delay,
            dag_vdf_sortition_total_vote_count_until_period: 0.into(),
        },
    )
    .unwrap()
}

pub(super) fn final_chain_with_vote_validator_and_account(
    storage: Arc<Storage>,
    voter: [u8; 20],
    vrf_key: [u8; 32],
    stake: u64,
    account: [u8; 20],
) -> FinalChain {
    use rustaxa_types::{
        DposTokenAmount, FinalChainAccountBalance, GenesisAccount, GenesisDposConfig,
        GenesisValidator, GenesisValidatorMetadata,
    };

    let stake = U256::from(stake).to_big_endian().to_vec();
    FinalChain::new(
        storage,
        0.into(),
        0,
        vec![GenesisAccount {
            address: account,
            balance: FinalChainAccountBalance::from_cpp_genesis_bytes(
                &U256::from(1_000_000u64).to_big_endian(),
            )
            .unwrap(),
        }],
        vec![GenesisValidator {
            address: voter,
            vrf_key,
            total_stake: stake.clone(),
            delegations: vec![(voter, stake)],
            metadata: GenesisValidatorMetadata {
                owner: voter,
                commission: 0,
                description: String::new(),
                endpoint: String::new(),
            },
        }],
        GenesisDposConfig {
            eligibility_balance_threshold: DposTokenAmount::from(U256::from(1_000u64)),
            vote_eligibility_balance_step: DposTokenAmount::from(U256::from(1_000u64)),
            validator_maximum_stake: DposTokenAmount::from(U256::from(30_000u64)),
            minimum_deposit: DposTokenAmount::zero(),
            commission_change_delta: 0,
            commission_change_frequency: 0,
            delegation_delay: 0,
            dag_vdf_sortition_total_vote_count_until_period: 0.into(),
        },
    )
    .unwrap()
}

pub(super) fn generated_vote_at_period(
    block_hash: H256,
    period: u64,
) -> crate::pbft_vote_generation::PbftGeneratedVote {
    generate_pbft_vote(PbftVoteGenerationInput {
        block_hash,
        vote_type: PbftVoteType::Cert,
        period,
        round: 2,
        step: 3,
        node_secret: NODE_SECRET,
        vrf_secret: VRF_SECRET,
        expected_voter: voter_from_secret(&NODE_SECRET).into(),
        expected_vrf_public_key: vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
    })
    .unwrap()
}

pub(super) fn vote_validation_request(
    has_preverified_weight: bool,
    preverified_weight: u64,
) -> PbftVoteAdmissionValidationRequest {
    PbftVoteAdmissionValidationRequest {
        strict_vrf: true,
        committee_size: 100,
        number_of_proposers: 20,
        has_preverified_weight,
        preverified_weight,
    }
}

pub(super) fn invalid_signature_vote(block_hash: H256, period: u64) -> Vec<u8> {
    let vote = generated_vote_at_period(block_hash, period);
    let vote_rlp = Rlp::new(&vote.vote_rlp);
    let mut invalid_signature_vote = RlpStream::new_list(3);
    let block_hash: H256 = vote_rlp.val_at(0).unwrap();
    let sortition_rlp: Vec<u8> = vote_rlp.val_at(1).unwrap();
    invalid_signature_vote.append(&block_hash);
    invalid_signature_vote.append(&sortition_rlp);
    invalid_signature_vote.append(&vec![0_u8; 65]);
    invalid_signature_vote.out().to_vec()
}

pub(super) fn service_with_test_chain(
    stake: u64,
    voter_secret: [u8; 32],
) -> (PbftService, FinalChain) {
    let (_, storage) = temp_storage("pbft_service_vote_generation_chain");
    let service = PbftService::restore(storage.clone(), config(0)).unwrap();
    let voter = voter_from_secret(&voter_secret);
    let final_chain = final_chain_with_vote_validator(
        storage,
        voter,
        vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        stake,
    );
    (service, final_chain)
}

pub(super) fn vote_input(
    vote_type: PbftVoteType,
    step: u64,
    secret: [u8; 32],
    period: u64,
) -> PbftVoteGenerationInput {
    PbftVoteGenerationInput {
        block_hash: H256::from_low_u64_be(0x11),
        vote_type,
        period,
        round: 1,
        step,
        node_secret: secret,
        vrf_secret: VRF_SECRET,
        expected_voter: voter_from_secret(&secret).into(),
        expected_vrf_public_key: vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
    }
}

pub(super) fn proposer_sortition_request(
    voter_secret: [u8; 32],
    pbft_period: u64,
    pbft_round: u64,
    number_of_proposers: u64,
) -> PbftProposerSortitionRequest {
    let expected_voter = voter_from_secret(&voter_secret);
    let signing_key = SigningKey::from_slice(&voter_secret).unwrap();
    let point = signing_key.verifying_key().to_sec1_point(false);
    let mut voter_public_key = [0_u8; 64];
    voter_public_key.copy_from_slice(&point.as_bytes()[1..]);

    PbftProposerSortitionRequest {
        pbft_period,
        pbft_round,
        number_of_proposers,
        vrf_secret: VRF_SECRET,
        expected_vrf_public_key: vrf::public_key_from_secret(&VRF_SECRET).unwrap(),
        voter_public_key,
        expected_voter: H160::from(expected_voter),
    }
}

pub(super) fn vote_progress_context(threshold: u64) -> PbftVoteProgressContext {
    PbftVoteProgressContext {
        current_period: 12,
        current_round: 2,
        max_future_period_delta: 0,
        two_t_plus_one_threshold: Some(threshold),
        require_proposed_block_sidecar: false,
        slashing_enabled: true,
    }
}

pub(super) fn vote_event_flags() -> PbftVoteEventFactFlags {
    PbftVoteEventFactFlags {
        vote_already_known: false,
        carries_proposed_block: true,
        valid_stale_reward_vote: false,
    }
}
