//! Fixtures for concrete execution and projection parity.

use super::*;

#[test]
fn empty_calldata_kind_tracks_sequential_code_creation_and_deletion() {
    let address = [7; 20];
    let mut accounts = HashMap::new();
    let transfer = FINAL_CHAIN_EXECUTION_TX_KIND_NATIVE_VALUE_TRANSFER;
    assert!(concrete_native_envelope_kind(
        transfer,
        Some(address),
        &accounts
    ));
    let mut created = empty_account();
    created.code_size = 1;
    created.code_hash = [8; 32];
    accounts.insert(address, created);
    assert!(!concrete_native_envelope_kind(
        transfer,
        Some(address),
        &accounts
    ));
    assert!(concrete_native_envelope_kind(
        FINAL_CHAIN_EXECUTION_TX_KIND_DPOS_CONTRACT,
        Some(address),
        &accounts
    ));
    accounts.remove(&address);
    assert!(concrete_native_envelope_kind(
        transfer,
        Some(address),
        &accounts
    ));
    assert!(!concrete_native_envelope_kind(transfer, None, &accounts));
}

use rlp::RlpStream;
use rustaxa_storage::Config;
use rustaxa_types::GenesisValidatorMetadata;
use std::path::PathBuf;

fn temp_db_path(test_name: &str) -> PathBuf {
    crate::test_paths::new_path(&format!("rustaxa-consensus-concrete-{test_name}"))
}

fn genesis_account(address: [u8; 20], balance: U256) -> GenesisAccount {
    GenesisAccount {
        address,
        balance: rustaxa_types::FinalChainAccountBalance::from_cpp_genesis_bytes(
            &balance.to_big_endian(),
        )
        .unwrap(),
    }
}

struct TestTransactionInput {
    hash_byte: u8,
    sender: [u8; 20],
    receiver: Option<[u8; 20]>,
    nonce: u64,
    value: U256,
    gas_price: U256,
    gas_limit: u64,
    data: Vec<u8>,
    rlp: Vec<u8>,
}

fn test_transaction(input: TestTransactionInput) -> FinalizationTransaction {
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

fn genesis_validator(address: [u8; 20], stake: U256) -> GenesisValidator {
    GenesisValidator {
        address,
        vrf_key: [address[0]; 32],
        total_stake: stake.to_big_endian().to_vec(),
        delegations: vec![(address, stake.to_big_endian().to_vec())],
        metadata: GenesisValidatorMetadata::default(),
    }
}

fn new_final_chain_with_dpos(
    storage: Arc<Storage>,
    validators: Vec<GenesisValidator>,
    threshold: U256,
    vote_step: U256,
    maximum_stake: U256,
) -> FinalChain {
    FinalChain::new(
        storage,
        1_000_000.into(),
        0,
        vec![],
        validators,
        GenesisDposConfig {
            eligibility_balance_threshold: threshold.into(),
            vote_eligibility_balance_step: vote_step.into(),
            validator_maximum_stake: maximum_stake.into(),
            ..Default::default()
        },
    )
    .unwrap()
}

fn concrete_rows(storage: &ConcreteRawStorageMap) -> Vec<FinalChainConcreteStorageProjection> {
    storage
        .iter()
        .map(
            |((contract, key), values)| FinalChainConcreteStorageProjection {
                contract: *contract,
                key: *key,
                value: values.first().cloned().unwrap(),
            },
        )
        .collect()
}

mod replay;
mod storage;
mod validation;
