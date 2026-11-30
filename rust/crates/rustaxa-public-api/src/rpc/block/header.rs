//! Ethereum-compatible JSON fields for a finalized FinalChain header.

use rustaxa_consensus::FinalChainBlockView;
use rustaxa_types::codec::rlp::final_chain::{
    decode_legacy_block_header, ethereum_block_header_size,
};
use rustaxa_types::final_chain::FinalChainBlockHeader;
use serde_json::{json, Value};

use super::{hex_data, owner_error, quantity, Error};

/// Decodes a queried block header and checks it against the indexed hash.
/// Missing blocks are null. Invalid or inconsistent header data returns an error.
pub(crate) fn decode_header(
    view: &FinalChainBlockView,
) -> Result<Option<FinalChainBlockHeader>, Error> {
    if !view.found {
        return Ok(None);
    }
    // The stored hash can outlive the period data needed to rebuild a header.
    if view.header_rlp.is_empty() {
        return Err(Error::Internal(
            concat!(
                "Throw location unknown (consider using BOOST_THROW_EXCEPTION)\n",
                "Dynamic exception type: taraxa::util::InvalidEncodingSize\n"
            )
            .into(),
        ));
    }
    let header = decode_legacy_block_header(&view.header_rlp).map_err(owner_error)?;
    if header.hash.0 != view.hash {
        return Err(Error::Internal(
            "CONSENSUS_QUERY_ETH_BLOCK_HASH_MISMATCH".into(),
        ));
    }
    Ok(Some(header))
}

/// Formats a finalized block header. The size is the Ethereum header RLP length.
/// The caller adds the transaction list when the wire method requires it.
pub(crate) fn format_header(header: &FinalChainBlockHeader) -> Value {
    let author = hex_data(header.author.as_bytes());
    json!({
        "parentHash": hex_data(header.parent_hash.as_bytes()),
        "sha3Uncles": "0x1dcc4de8dec75d7aab85b567b6ccd41ad312451b948a7413f0a142fd40d49347",
        "stateRoot": hex_data(header.state_root.as_bytes()),
        "transactionsRoot": hex_data(header.transactions_root.as_bytes()),
        "receiptsRoot": hex_data(header.receipts_root.as_bytes()),
        "number": quantity(header.number.as_u64()),
        "gasUsed": quantity(header.gas_used.as_u64()),
        "gasLimit": quantity(header.gas_limit.as_u64()),
        "extraData": hex_data(&header.extra_data),
        "logsBloom": hex_data(header.log_bloom.as_bytes()),
        "timestamp": quantity(header.timestamp),
        "author": &author,
        "miner": &author,
        "mixHash": "0x0000000000000000000000000000000000000000000000000000000000000000",
        "nonce": "0x0000000000000000",
        "uncles": [],
        "hash": hex_data(header.hash.as_bytes()),
        "difficulty": "0x0",
        "totalDifficulty": "0x0",
        "totalReward": quantity(header.total_reward.as_u256()),
        "size": quantity(ethereum_block_header_size(header)),
    })
}
