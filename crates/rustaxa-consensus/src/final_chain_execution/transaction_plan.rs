//! Checks transaction count and classifies the ordered execution inputs.

use super::*;

pub(super) fn validate_regular_transaction_count(count: usize) -> Result<(), &'static str> {
    u32::try_from(count)
        .map(|_| ())
        .map_err(|_| "FINAL_CHAIN_REGULAR_TRANSACTION_COUNT_EXCEEDS_U32")
}

pub(super) fn validate_combined_transaction_count(
    regular_count: usize,
    system_count: usize,
) -> Result<(), &'static str> {
    let count = regular_count
        .checked_add(system_count)
        .ok_or("FINAL_CHAIN_COMBINED_TRANSACTION_COUNT_EXCEEDS_U32")?;
    u32::try_from(count)
        .map(|_| ())
        .map_err(|_| "FINAL_CHAIN_COMBINED_TRANSACTION_COUNT_EXCEEDS_U32")
}

pub(super) fn classify_ordered_execution_transactions(
    transactions: &[FinalizationTransaction],
) -> Result<Vec<FinalChainEvmTransactionInput>, anyhow::Error> {
    transactions
        .iter()
        .enumerate()
        .map(|(position, transaction)| {
            let kind = transaction_kind(transaction);
            Ok(FinalChainEvmTransactionInput {
                position: FinalChainTransactionPosition::try_from(position).map_err(|_| {
                    anyhow::anyhow!("FINAL_CHAIN_REGULAR_TRANSACTION_COUNT_EXCEEDS_U32")
                })?,
                hash: transaction.hash,
                sender: transaction.sender,
                receiver: transaction.receiver,
                nonce: transaction.nonce.clone(),
                value: transaction.value,
                gas_price: transaction.gas_price,
                gas_limit: transaction.gas_limit,
                data: transaction.data.clone(),
                rlp: transaction.rlp.clone(),
                kind,
                is_system: false,
            })
        })
        .collect()
}

pub(super) fn count_external_evm_transactions(
    transactions: &[FinalChainEvmTransactionInput],
) -> u64 {
    transactions
        .iter()
        .filter(|transaction| {
            matches!(
                transaction.kind,
                FINAL_CHAIN_EXECUTION_TX_KIND_EXTERNAL_EVM_CALL
                    | FINAL_CHAIN_EXECUTION_TX_KIND_EXTERNAL_EVM_CREATE
            )
        })
        .count() as u64
}

fn transaction_kind(transaction: &FinalizationTransaction) -> u8 {
    if transaction.receiver == Some(DPOS_CONTRACT_ADDRESS) {
        FINAL_CHAIN_EXECUTION_TX_KIND_DPOS_CONTRACT
    } else if transaction.receiver == Some(SLASHING_CONTRACT_ADDRESS) {
        FINAL_CHAIN_EXECUTION_TX_KIND_SLASHING_CONTRACT
    } else if transaction.receiver.is_none() {
        FINAL_CHAIN_EXECUTION_TX_KIND_EXTERNAL_EVM_CREATE
    } else if !transaction.data.is_empty() {
        FINAL_CHAIN_EXECUTION_TX_KIND_EXTERNAL_EVM_CALL
    } else {
        FINAL_CHAIN_EXECUTION_TX_KIND_NATIVE_VALUE_TRANSFER
    }
}

pub(super) fn execution_request_id(
    block_number: FinalChainBlockNumber,
    metadata: &rustaxa_types::PbftBlockMetadata,
    block_gas_limit: FinalChainGas,
    prior_state: FinalChainExternalEvmCommittedStateDescriptor,
    transactions: &[FinalChainEvmTransactionInput],
) -> [u8; 32] {
    use tiny_keccak::{Hasher, Keccak};

    let mut hasher = Keccak::v256();
    // Version the identity domain because the exact concrete prior descriptor
    // is now consensus-critical and prevents cross-root replay.
    hasher.update(b"rustaxa-final-chain-evm-execution-v3");
    hasher.update(&block_number.as_u64().to_be_bytes());
    hasher.update(&prior_state.period.as_u64().to_be_bytes());
    hasher.update(&prior_state.state_root);
    hasher.update(metadata.author.as_bytes());
    hasher.update(&metadata.timestamp.to_be_bytes());
    hasher.update(&block_gas_limit.as_u64().to_be_bytes());
    for transaction in transactions {
        hasher.update(&u64::from(transaction.position.as_u32()).to_be_bytes());
        hasher.update(&transaction.hash);
        hasher.update(&transaction.sender);
        match transaction.receiver {
            Some(receiver) => {
                hasher.update(&[1]);
                hasher.update(&receiver);
            }
            None => hasher.update(&[0]),
        }
        let nonce_bytes = transaction.nonce.to_bytes();
        hasher.update(&(nonce_bytes.len() as u32).to_be_bytes());
        hasher.update(&nonce_bytes);
        if transaction.is_system {
            hasher.update(&transaction.value.to_legacy_minimal_bytes());
        } else {
            hasher.update(&transaction.value.to_fixed_be_bytes());
        }
        if transaction.is_system {
            hasher.update(&u256_to_big_endian(transaction.gas_price.as_u256()));
        } else {
            hasher.update(&transaction.gas_price.to_fixed_be_bytes());
        }
        hasher.update(&transaction.gas_limit.as_u64().to_be_bytes());
        hasher.update(&transaction.data);
        hasher.update(&transaction.rlp);
        hasher.update(&[transaction.kind]);
        hasher.update(&[u8::from(transaction.is_system)]);
    }
    let mut request_id = [0u8; 32];
    hasher.finalize(&mut request_id);
    request_id
}
