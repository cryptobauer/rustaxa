use super::*;

pub(super) fn temp_db_path(test_name: &str) -> PathBuf {
    crate::test_paths::new_path(&format!("rustaxa-consensus-final-chain-{test_name}"))
}

pub(super) fn header_data_rlp(gas_used: u64, total_reward: U256) -> Vec<u8> {
    let mut header_stream = RlpStream::new_list(7);
    header_stream.append(&H256::from_low_u64_be(1));
    header_stream.append(&H256::from_low_u64_be(2));
    header_stream.append(&H256::from_low_u64_be(3));
    header_stream.append(&H256::from_low_u64_be(4));
    header_stream.append(&[0u8; 256].as_slice());
    header_stream.append(&gas_used);
    header_stream.append(&total_reward);
    header_stream.out().to_vec()
}

pub(super) fn keccak256(data: &[u8]) -> H256 {
    use tiny_keccak::{Hasher, Keccak};

    let mut hasher = Keccak::v256();
    hasher.update(data);
    let mut output = [0u8; 32];
    hasher.finalize(&mut output);
    H256::from(output)
}

fn append_pbft_block_fields(stream: &mut RlpStream, period: u64, timestamp: u64) {
    stream.append(&H256::from_low_u64_be(10));
    stream.append(&H256::from_low_u64_be(11));
    stream.append(&H256::from_low_u64_be(12));
    stream.append(&H256::from_low_u64_be(13));
    stream.append(&period);
    stream.append(&timestamp);
    stream.begin_list(0);
}

pub(super) fn signed_pbft_block(signing_key: &SigningKey, period: u64, timestamp: u64) -> Vec<u8> {
    let mut unsigned_stream = RlpStream::new_list(7);
    append_pbft_block_fields(&mut unsigned_stream, period, timestamp);
    let message_hash = keccak256(&unsigned_stream.out());
    let (signature, recovery_id) = signing_key
        .sign_prehash_recoverable(message_hash.as_bytes())
        .unwrap();
    let mut signature_bytes = signature.to_bytes().to_vec();
    signature_bytes.push(recovery_id.to_byte());

    let mut signed_stream = RlpStream::new_list(8);
    append_pbft_block_fields(&mut signed_stream, period, timestamp);
    signed_stream.append(&signature_bytes);
    signed_stream.out().to_vec()
}

pub(super) fn address_from_signing_key(signing_key: &SigningKey) -> H160 {
    let public_key = signing_key.verifying_key().to_encoded_point(false);
    let public_key_hash = keccak256(&public_key.as_bytes()[1..]);
    H160::from_slice(&public_key_hash.as_bytes()[12..])
}

pub(super) fn register_validator_proof(
    signing_key: &SigningKey,
    validator: [u8; 20],
    recovery_id: Option<u8>,
) -> Vec<u8> {
    let mut message = [0u8; 32];
    {
        use tiny_keccak::{Hasher, Keccak};
        let mut hasher = Keccak::v256();
        hasher.update(&validator);
        hasher.finalize(&mut message);
    }
    let (signature, signature_recovery_id) = signing_key
        .sign_prehash_recoverable(&message)
        .expect("register validator proof signing should succeed");
    let mut proof = signature.to_bytes().to_vec();
    proof.push(
        recovery_id.unwrap_or_else(|| signature_recovery_id.to_byte().checked_add(27).unwrap()),
    );
    proof
}

fn period_data_rlp(pbft_block_rlp: &[u8], transaction_rlps: &[Vec<u8>]) -> Vec<u8> {
    let mut stream = RlpStream::new_list(4);
    stream.append_raw(pbft_block_rlp, 1);
    stream.begin_list(0);
    stream.begin_list(0);
    stream.begin_list(transaction_rlps.len());
    for transaction_rlp in transaction_rlps {
        stream.append_raw(transaction_rlp, 1);
    }
    stream.out().to_vec()
}

pub(super) fn write_period_data(
    storage: &Storage,
    period: u64,
    pbft_block_rlp: &[u8],
    transaction_rlps: &[Vec<u8>],
) {
    let mut batch = storage.create_write_batch();
    storage
        .batch_put_raw(
            &mut batch,
            Column::PeriodData,
            &period.to_le_bytes(),
            &period_data_rlp(pbft_block_rlp, transaction_rlps),
        )
        .unwrap();
    storage.commit_write_batch_with_sync(batch, false).unwrap();
}

pub(super) struct TestTransactionInput {
    pub(super) hash_byte: u8,
    pub(super) sender: [u8; 20],
    pub(super) receiver: Option<[u8; 20]>,
    pub(super) nonce: u64,
    pub(super) value: U256,
    pub(super) gas_price: U256,
    pub(super) gas_limit: u64,
    pub(super) data: Vec<u8>,
    pub(super) rlp: Vec<u8>,
}

pub(super) fn test_transaction(input: TestTransactionInput) -> FinalizationTransaction {
    let TestTransactionInput {
        hash_byte,
        sender,
        receiver,
        nonce,
        value,
        gas_price,
        gas_limit,
        data,
        rlp,
    } = input;

    FinalizationTransaction {
        hash: [hash_byte; 32],
        sender,
        receiver,
        nonce: nonce.into(),
        value: value.into(),
        gas_price: gas_price.into(),
        gas_limit: gas_limit.into(),
        data,
        rlp,
    }
}

pub(super) fn genesis_account(address: [u8; 20], balance: U256) -> GenesisAccount {
    GenesisAccount {
        address,
        balance: rustaxa_types::FinalChainAccountBalance::from_cpp_genesis_bytes(
            &balance.to_big_endian(),
        )
        .unwrap(),
    }
}

pub(super) fn genesis_validator(address: [u8; 20], stake: U256) -> GenesisValidator {
    genesis_validator_with_metadata(address, stake, [0; 20], 0, "", "")
}

pub(super) fn genesis_validator_with_metadata(
    address: [u8; 20],
    stake: U256,
    owner: [u8; 20],
    commission: u16,
    description: &str,
    endpoint: &str,
) -> GenesisValidator {
    GenesisValidator {
        address,
        vrf_key: [address[0]; 32],
        total_stake: u256_to_big_endian(stake),
        delegations: vec![(address, u256_to_big_endian(stake))],
        metadata: GenesisValidatorMetadata {
            owner,
            commission,
            description: description.to_string(),
            endpoint: endpoint.to_string(),
        },
    }
}

pub(super) fn dpos_call_request(block_number: u64, input: Vec<u8>) -> FinalChainCallRequest {
    FinalChainCallRequest {
        block_number: block_number.into(),
        sender: [0u8; 20],
        receiver: Some(DPOS_CONTRACT_ADDRESS),
        value: U256::zero().into(),
        gas_price: U256::zero().into(),
        gas_limit: 1_000_000.into(),
        input,
    }
}

pub(super) fn legacy_vrf_sortition_rlp(
    period: u64,
    round: u32,
    step: u32,
    proof_byte: u8,
) -> Vec<u8> {
    let mut stream = RlpStream::new_list(4);
    stream.append(&period);
    stream.append(&round);
    stream.append(&step);
    stream.append(&vec![proof_byte; 80]);
    stream.out().to_vec()
}

fn legacy_pbft_vote_hash(block_hash: H256, vrf_sortition_rlp: &[u8]) -> H256 {
    let mut stream = RlpStream::new_list(2);
    stream.append(&block_hash);
    stream.append(&vrf_sortition_rlp);
    keccak256(&stream.out())
}

pub(super) fn signed_legacy_pbft_vote(
    signing_key: &SigningKey,
    block_hash: H256,
    vrf_sortition_rlp: &[u8],
) -> Vec<u8> {
    let vote_hash = legacy_pbft_vote_hash(block_hash, vrf_sortition_rlp);
    let (signature, recovery_id) = signing_key
        .sign_prehash_recoverable(vote_hash.as_bytes())
        .unwrap();
    let mut signature_bytes = signature.to_bytes().to_vec();
    signature_bytes.push(recovery_id.to_byte());

    let mut stream = RlpStream::new_list(3);
    stream.append(&block_hash);
    stream.append(&vrf_sortition_rlp);
    stream.append(&signature_bytes);
    stream.out().to_vec()
}

pub(super) fn undelegation_loaded_node_chain(
    label: &str,
    magnolia: u64,
    split: bool,
) -> (FinalChain, Arc<Storage>, PathBuf) {
    let path = temp_db_path(label);
    let storage = Arc::new(Storage::new(Config::new(path.clone())).unwrap());
    let validator = [0x33; 20];
    let other = [0x34; 20];
    let mut genesis =
        genesis_validator_with_metadata(validator, U256::from(10_000u64), validator, 0, "", "");
    if split {
        genesis.delegations = vec![
            (validator, u256_to_big_endian(U256::from(5_000u64))),
            (other, u256_to_big_endian(U256::from(5_000u64))),
        ];
    }
    let chain = FinalChain::new_with_rewards_config(
        storage.clone(),
        200_000.into(),
        0,
        vec![
            genesis_account(validator, U256::from(1_000_000u64)),
            genesis_account(other, U256::from(1_000_000u64)),
        ],
        vec![genesis],
        GenesisDposConfig::default(),
        FinalChainRewardsConfig {
            magnolia_period: magnolia.into(),
            ..Default::default()
        },
    )
    .unwrap();
    (chain, storage, path)
}

pub(super) fn new_final_chain(
    storage: Arc<Storage>,
    block_gas_limit: u64,
    genesis_timestamp: u64,
    genesis_accounts: Vec<GenesisAccount>,
    genesis_validators: Vec<GenesisValidator>,
) -> FinalChain {
    FinalChain::new(
        storage,
        block_gas_limit.into(),
        genesis_timestamp,
        genesis_accounts,
        genesis_validators,
        GenesisDposConfig::default(),
    )
    .unwrap()
}

pub(super) fn new_final_chain_with_dpos(
    storage: Arc<Storage>,
    genesis_validators: Vec<GenesisValidator>,
    threshold: U256,
    vote_step: U256,
    maximum_stake: U256,
) -> FinalChain {
    new_final_chain_with_dpos_boundary(
        storage,
        genesis_validators,
        threshold,
        vote_step,
        maximum_stake,
        0,
    )
}

pub(super) fn new_final_chain_with_dpos_boundary(
    storage: Arc<Storage>,
    genesis_validators: Vec<GenesisValidator>,
    threshold: U256,
    vote_step: U256,
    maximum_stake: U256,
    dag_vdf_sortition_total_vote_count_until_period: u64,
) -> FinalChain {
    let genesis_dpos_config = GenesisDposConfig {
        eligibility_balance_threshold: DposTokenAmount::from(threshold),
        vote_eligibility_balance_step: DposTokenAmount::from(vote_step),
        validator_maximum_stake: DposTokenAmount::from(maximum_stake),
        minimum_deposit: DposTokenAmount::zero(),
        commission_change_delta: 0,
        commission_change_frequency: 0,
        delegation_delay: 0,
        dag_vdf_sortition_total_vote_count_until_period:
            dag_vdf_sortition_total_vote_count_until_period.into(),
    };

    FinalChain::new(
        storage,
        0.into(),
        0,
        vec![],
        genesis_validators,
        genesis_dpos_config,
    )
    .unwrap()
}
