use super::*;
use ethereum_types::{H160, H256, U256};
use k256::ecdsa::SigningKey;
use k256::ecdsa::signature::hazmat::PrehashSigner;
use rlp::RlpStream;
use rustaxa_storage::{Config, StatusField};
use rustaxa_types::FinalChainBlockNumber;

struct UnusedExecution;

impl ConsensusExecutionPort for UnusedExecution {
    fn load_pillar_anchor_state(
        &self,
        _request: &crate::consensus_application_runtime::PillarAnchorStateRequest,
    ) -> Result<crate::consensus_application_runtime::PillarAnchorStateReport> {
        bail!("unused pillar lookup")
    }
}

fn bootstrap(path: std::path::PathBuf) -> ConsensusApplicationBootstrap {
    ConsensusApplicationBootstrap {
        storage_path: path,
        schema_major: 7,
        schema_minor: 3,
        storage_genesis_hash: H256::repeat_byte(1),
        final_chain: ConsensusFinalChainConfig {
            block_gas_limit: 1_000_000.into(),
            genesis_timestamp: 42,
            state_api_committed_period: 0,
            state_api_committed_root: H256::repeat_byte(3),
            bridge_contract_address: [0; 20],
            genesis_accounts: Vec::new(),
            genesis_validators: Vec::new(),
            genesis_dpos: GenesisDposConfig::default(),
            rewards: FinalChainRewardsConfig::default(),
        },
        consensus: deterministic_test_config(),
    }
}

fn temp_path(name: &str) -> std::path::PathBuf {
    crate::test_paths::new_path(name)
}

fn signed_public_transaction_with_gas(gas: u64) -> (Vec<u8>, [u8; 20]) {
    use tiny_keccak::{Hasher, Keccak};
    let key = SigningKey::from_slice(&[0x33; 32]).expect("fixed signing key");
    let nonce = U256::from(1);
    let gas_price = U256::from(2);
    let receiver = H160::repeat_byte(0x44);
    let value = U256::from(3);
    let chain_id = 2_999_u64;
    let mut unsigned = RlpStream::new_list(9);
    unsigned.append(&nonce);
    unsigned.append(&gas_price);
    unsigned.append(&gas);
    unsigned.append(&receiver);
    unsigned.append(&value);
    unsigned.append(&Vec::<u8>::new());
    unsigned.append(&U256::from(chain_id));
    unsigned.append(&U256::zero());
    unsigned.append(&U256::zero());
    let mut digest = [0; 32];
    let mut hasher = Keccak::v256();
    hasher.update(&unsigned.out());
    hasher.finalize(&mut digest);
    let (signature, recovery_id) = key.sign_prehash(&digest).expect("sign transaction");
    let signature = signature.to_bytes();
    let mut signed = RlpStream::new_list(9);
    signed.append(&nonce);
    signed.append(&gas_price);
    signed.append(&gas);
    signed.append(&receiver);
    signed.append(&value);
    signed.append(&Vec::<u8>::new());
    signed.append(&U256::from(
        chain_id * 2 + 35 + u64::from(recovery_id.to_byte()),
    ));
    signed.append(&U256::from_big_endian(&signature[..32]));
    signed.append(&U256::from_big_endian(&signature[32..]));
    let bytes = signed.out().to_vec();
    let sender = LegacyTransactionEnvelope::decode(&bytes)
        .expect("decode signed transaction")
        .sender
        .expect("recover sender");
    (bytes, sender.0)
}

fn signed_public_transaction() -> (Vec<u8>, [u8; 20]) {
    signed_public_transaction_with_gas(21_000)
}

fn public_submission_request(transaction_rlp: Vec<u8>) -> PublicTransactionSubmissionRequest {
    PublicTransactionSubmissionRequest {
        transaction_rlp,
        expected_chain_id: 2_999,
        maximum_gas_limit: 1_000_000,
        minimum_gas_price: U256::one(),
        last_block_number: 0,
        cornus_active: false,
    }
}

fn public_account_facts(sender: [u8; 20]) -> PublicTransactionFinalChainFacts {
    PublicTransactionFinalChainFacts {
        sender,
        account_found: true,
        account_nonce: U256::zero(),
        account_balance: U256::MAX,
        finalized_period: None,
    }
}

pub(super) fn execution_configuration_bootstrap(
    path: std::path::PathBuf,
) -> ConsensusApplicationBootstrap {
    let mut value = bootstrap(path);
    value.consensus.pbft.network_identity.chain_id =
        value.consensus.pbft.process_synced_policy.chain_id;
    value.consensus.pbft.network_identity.genesis_hash = value.storage_genesis_hash.0;
    value.consensus.dag_transaction.dag.genesis_hash = H256::repeat_byte(2);
    value.final_chain.rewards.committee_size =
        value.consensus.pbft.committee_size.try_into().unwrap();
    value.final_chain.rewards.magnolia_period =
        value.consensus.pbft.magnolia_activation_period.into();
    value.final_chain.rewards.cacti_period = value.consensus.pbft.cacti_block.into();
    value.final_chain.rewards.cornus_period = value.consensus.pbft.cornus_activation_period.into();
    value.final_chain.rewards.dpos_blocks_per_year = value
        .consensus
        .pbft
        .process_synced_policy
        .dpos_blocks_per_year;
    value.final_chain.rewards.aspen_part_two_period = FinalChainBlockNumber::MAX;
    value.final_chain.genesis_dpos.eligibility_balance_threshold = U256::one().into();
    value.final_chain.genesis_dpos.vote_eligibility_balance_step = U256::one().into();
    value.final_chain.genesis_dpos.validator_maximum_stake = U256::from(100).into();
    value
}

mod bootstrap;
mod configuration;
mod dag;
mod dag_pipeline;
mod transaction;
