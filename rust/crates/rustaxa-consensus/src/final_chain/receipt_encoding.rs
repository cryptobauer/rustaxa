//! Encodes finalized receipts and derives block and index blooms.

use super::*;

pub(super) fn empty_trie_root() -> ethereum_types::H256 {
    ethereum_types::H256::from(EMPTY_TRIE_ROOT)
}

pub(super) fn empty_receipts_rlp() -> Vec<u8> {
    rlp::RlpStream::new_list(0).out().to_vec()
}

pub(super) fn encode_receipts_rlp(receipts: &[Vec<u8>]) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(receipts.len());
    for receipt in receipts {
        stream.append_raw(receipt, 1);
    }
    stream.out().to_vec()
}

pub(super) fn encode_native_receipts(receipts: &[NativeReceipt]) -> Vec<Vec<u8>> {
    receipts.iter().map(encode_receipt_rlp).collect()
}

pub(super) fn encode_receipt_rlp(receipt: &NativeReceipt) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(5);
    stream.append(&receipt.status_code);
    stream.append(&receipt.gas_used.as_u64());
    stream.append(&receipt.cumulative_gas_used.as_u64());
    stream.begin_list(receipt.logs.len());
    for log in &receipt.logs {
        stream.begin_list(3);
        stream.append(&log.address.as_slice());
        stream.begin_list(log.topics.len());
        for topic in &log.topics {
            stream.append(&topic.as_slice());
        }
        stream.append(&log.data.as_slice());
    }
    if let Some(address) = receipt.new_contract_address {
        stream.append(&address.as_slice());
    } else {
        stream.append(&0u8);
    }
    stream.out().to_vec()
}

pub(super) fn block_log_bloom(receipts: &[NativeReceipt]) -> FinalChainLogBloom {
    let mut bloom = FinalChainLogBloom::ZERO;
    for receipt in receipts {
        for log in &receipt.logs {
            add_bloom_value(&mut bloom, &log.address);
            for topic in &log.topics {
                add_bloom_value(&mut bloom, topic);
            }
        }
    }
    bloom
}

pub(super) fn final_chain_bloom_index_units(level_count: u64) -> Result<u64, anyhow::Error> {
    let mut units = 1u64;
    for _ in 0..level_count {
        units = units
            .checked_mul(FINAL_CHAIN_BLOOM_INDEX_SIZE as u64)
            .ok_or_else(|| anyhow::anyhow!("final-chain bloom index unit overflow"))?;
    }
    Ok(units)
}

pub(super) fn log_bloom_contains(stored: &FinalChainLogBloom, query: &FinalChainLogBloom) -> bool {
    stored
        .as_ref()
        .iter()
        .zip(query.as_ref())
        .all(|(stored, query)| stored & query == *query)
}

pub(super) fn add_bloom_value(bloom: &mut FinalChainLogBloom, value: &[u8]) {
    use tiny_keccak::{Hasher, Keccak};

    let mut hasher = Keccak::v256();
    hasher.update(value);
    let mut hash = [0u8; 32];
    hasher.finalize(&mut hash);
    for offset in [0usize, 2, 4] {
        let index = (((hash[offset] as usize) << 8) | hash[offset + 1] as usize) & 2047;
        bloom.as_mut_bytes()[255 - index / 8] |= 1 << (index % 8);
    }
}
