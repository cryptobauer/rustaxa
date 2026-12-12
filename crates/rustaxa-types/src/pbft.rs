//! PBFT chain links and proposer metadata. Use the link for continuity
//! checks and the metadata decoder when the author is required.

use ethereum_types::{H160, H256};

/// Minimal deterministic PBFT block linkage data used by consensus state machines.
///
/// The chain uses these fields to check continuity and recover anchors. Decoding a link
/// checks block framing and extracts the hashes and period. It does not verify the signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PbftBlockLink {
    /// Canonical signed PBFT block hash.
    pub block_hash: H256,
    /// Previous PBFT block hash encoded in the signed block.
    pub prev_block_hash: H256,
    /// DAG anchor hash encoded in the signed PBFT block.
    pub pivot_dag_block_hash: H256,
    /// PBFT period encoded in the signed block.
    pub period: u64,
}

/// Minimal proposer metadata decoded from a signed PBFT block.
///
/// FinalChain uses the recovered author, period, timestamp and optional extra-data bytes.
/// The historical eight-field block has no extra data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PbftBlockMetadata {
    pub author: H160,
    pub period: u64,
    pub timestamp: u64,
    pub extra_data: Vec<u8>,
}
