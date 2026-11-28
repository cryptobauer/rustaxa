//! Encodes receipts and derives log bloom and ordered roots.

use super::*;

pub(super) fn validate_and_clone_external_evm_receipt(
    result: &FinalChainEvmTransactionResult,
) -> Result<Vec<u8>, anyhow::Error> {
    let encoded = encode_external_evm_receipt(result);
    if encoded != result.receipt_rlp {
        anyhow::bail!("external EVM typed receipt fields do not match receipt RLP");
    }
    Ok(result.receipt_rlp.clone())
}

/// Encodes the existing five-field FinalChain receipt from execution facts.
///
/// Preserves status, gas, cumulative gas, ordered logs and the optional created
/// address. This is the stored receipt shape, not the six-field StateAPI
/// execution-result encoding. It does not validate gas/status consistency or
/// authorize publication; the existing session validator checks the report.
pub fn encode_external_evm_receipt(result: &FinalChainEvmTransactionResult) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(5);
    stream.append(&result.status);
    stream.append(&result.gas_used.as_u64());
    stream.append(&result.cumulative_gas_used.as_u64());
    stream.begin_list(result.logs.len());
    for log in &result.logs {
        stream.begin_list(3);
        stream.append(&log.address.as_slice());
        stream.begin_list(log.topics.len());
        for topic in &log.topics {
            stream.append(&topic.topic.as_slice());
        }
        stream.append(&log.data.as_slice());
    }
    if let Some(address) = result.new_contract_address {
        stream.append(&address.as_slice());
    } else {
        stream.append(&0u8);
    }
    stream.out().to_vec()
}

pub(super) fn encode_receipts_rlp(receipts: &[Vec<u8>]) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(receipts.len());
    for receipt in receipts {
        stream.append_raw(receipt, 1);
    }
    stream.out().to_vec()
}

pub(crate) fn block_log_bloom<'a>(
    logs: impl Iterator<Item = &'a FinalChainEvmLog>,
) -> FinalChainLogBloom {
    let mut bloom = FinalChainLogBloom::ZERO;
    for log in logs {
        add_bloom_value(&mut bloom, &log.address);
        for topic in &log.topics {
            add_bloom_value(&mut bloom, &topic.topic);
        }
    }
    bloom
}

pub(crate) fn add_bloom_value(bloom: &mut FinalChainLogBloom, value: &[u8]) {
    use tiny_keccak::{Hasher, Keccak};

    let mut hash = [0u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(value);
    hasher.finalize(&mut hash);

    for offset in [0usize, 2, 4] {
        let bit = (((hash[offset] as usize) << 8) | hash[offset + 1] as usize) & 2047;
        let byte_index = rustaxa_types::FINAL_CHAIN_LOG_BLOOM_BYTES - 1 - (bit / 8);
        bloom.as_mut_bytes()[byte_index] |= 1u8 << (bit % 8);
    }
}

pub(super) fn ordered_root<'a>(values: impl Iterator<Item = &'a [u8]>) -> H256 {
    H256::from_slice(ordered_trie_root::<KeccakHasher, _>(values).as_ref())
}

pub(super) fn u256_from_big_endian(bytes: &[u8]) -> U256 {
    U256::from_big_endian(bytes)
}

pub(super) fn u256_to_big_endian(value: U256) -> Vec<u8> {
    if value.is_zero() {
        return vec![0];
    }
    let bytes = value.to_big_endian();
    let first_nonzero = bytes
        .iter()
        .position(|byte| *byte != 0)
        .unwrap_or(bytes.len() - 1);
    bytes[first_nonzero..].to_vec()
}

pub(crate) fn u256_to_nonce_bytes(value: U256) -> Vec<u8> {
    if value.is_zero() {
        Vec::new()
    } else {
        u256_to_big_endian(value)
    }
}

pub(super) fn h256_from_slice(bytes: &[u8], field: &str) -> Result<H256, anyhow::Error> {
    if bytes.len() != 32 {
        anyhow::bail!("{field} must be 32 bytes, got {}", bytes.len());
    }
    Ok(H256::from_slice(bytes))
}
