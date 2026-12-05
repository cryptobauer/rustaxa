use super::*;
use anyhow::Result;
use ethereum_types::H160;
use ethereum_types::H256;
use k256::ecdsa::SigningKey;
use k256::ecdsa::signature::hazmat::PrehashSigner;
use rlp::RlpStream;
use rustaxa_storage::{Config, Storage};
use tiny_keccak::{Hasher, Keccak};

mod admission;
mod dag_storage;
mod finalization;
mod packing;
mod recovery;
mod restoration;
mod views;

fn unique_temp_dir(name: &str) -> std::path::PathBuf {
    crate::test_paths::new_path(name)
}

fn build_service_with_defaults(
    status_field: Option<u64>,
    initial_queue_size: usize,
    gas_pricer_config: GasPricerConfig,
) -> Result<(TransactionService, std::path::PathBuf)> {
    let temp_dir = unique_temp_dir("rustaxa_consensus_transaction_service_test");
    let storage = Arc::new(Storage::new(Config::new(temp_dir.clone()))?);
    if let Some(count) = status_field {
        storage
            .metadata()
            .write_status_field(StatusField::TrxCount as u8, count)?;
    }
    let service = TransactionService::restore(
        storage,
        TransactionServiceConfig {
            queue_max_size: initial_queue_size,
            gas_pricer_config,
            proposal_dag_gas_limit: 1_000_000,
        },
    )?;
    Ok((service, temp_dir))
}

fn keccak256(bytes: &[u8]) -> H256 {
    let mut output = [0u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(bytes);
    hasher.finalize(&mut output);
    H256::from(output)
}

fn period_data_with_transaction_rlps(transactions: &[Vec<u8>]) -> Vec<u8> {
    let mut txs = RlpStream::new_list(transactions.len());
    for tx in transactions {
        txs.append_raw(tx, 1);
    }
    let mut stream = RlpStream::new_list(5);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&[0xC0], 1);
    stream.append_raw(&txs.out(), 1);
    stream.append_raw(&[0xC0], 1);
    stream.out().to_vec()
}

fn signed_legacy_transaction_rlp(signing_key: &SigningKey) -> Vec<u8> {
    signed_legacy_transaction_rlp_with_fields(
        signing_key,
        U256::from(1),
        U256::from(2),
        21_000,
        U256::from(3),
    )
}

fn signed_legacy_transaction_rlp_with_fields(
    signing_key: &SigningKey,
    nonce: U256,
    gas_price: U256,
    gas: u64,
    value: U256,
) -> Vec<u8> {
    let chain_id = 2999_u64;
    let mut unsigned = RlpStream::new_list(9);
    unsigned.append(&nonce);
    unsigned.append(&gas_price);
    unsigned.append(&gas);
    unsigned.append(&H160::repeat_byte(0x44));
    unsigned.append(&value);
    unsigned.append(&Vec::<u8>::new());
    unsigned.append(&U256::from(chain_id));
    unsigned.append(&U256::zero());
    unsigned.append(&U256::zero());
    let (signature, recovery_id) = signing_key
        .sign_prehash(keccak256(&unsigned.out()).as_bytes())
        .expect("test transaction signing must succeed");
    let signature = signature.to_bytes();
    let mut signed = RlpStream::new_list(9);
    signed.append(&nonce);
    signed.append(&gas_price);
    signed.append(&gas);
    signed.append(&H160::repeat_byte(0x44));
    signed.append(&value);
    signed.append(&Vec::<u8>::new());
    signed.append(&U256::from(
        chain_id * 2 + 35 + u64::from(recovery_id.to_byte()),
    ));
    signed.append(&U256::from_big_endian(&signature[..32]));
    signed.append(&U256::from_big_endian(&signature[32..]));
    signed.out().to_vec()
}
