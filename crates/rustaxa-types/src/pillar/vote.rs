//! Pillar votes, signature recovery, and the shared-fields RLP bundle.

use super::{WORD_SIZE, u64_word, u256_word};
use crate::codec::rlp::list_item_count;
use crate::crypto::{keccak256, recover_address};
use anyhow::{Result, bail, ensure};
use ethereum_types::{H160, H256, U256};
use rlp::{Rlp, RlpStream};

const PILLAR_VOTE_RLP_FIELDS: usize = 3;

const OPTIMIZED_PILLAR_VOTES_BUNDLE_RLP_FIELDS: usize = 3;

const SIGNATURE_SIZE: usize = 65;
const COMPACT_SIGNATURE_SIZE: usize = 64;

/// A pillar vote carries a full 65-byte signature in RLP. The signed
/// Solidity encoding uses the compact EIP-2098 words `(r, vs)`.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PillarVote {
    /// PBFT period the vote is for.
    pub period: u64,
    /// Pillar block hash voted on.
    pub block_hash: H256,
    /// Recoverable 65-byte vote signature.
    pub signature: [u8; SIGNATURE_SIZE],
}

impl PillarVote {
    /// Encodes `[period, block_hash, signature]` as RLP.
    pub fn encode_rlp(&self) -> Vec<u8> {
        let mut stream = RlpStream::new_list(PILLAR_VOTE_RLP_FIELDS);
        stream.append(&self.period);
        stream.append(&self.block_hash);
        stream.append(&self.signature.as_slice());
        stream.out().to_vec()
    }

    /// Decodes `[period, block_hash, signature]` from standard pillar vote RLP.
    ///
    /// A full 65-byte signature is required.
    pub fn decode_rlp(bytes: &[u8]) -> Result<Self> {
        let rlp = Rlp::new(bytes);
        if list_item_count(&rlp)? != PILLAR_VOTE_RLP_FIELDS {
            bail!("pillar vote RLP must contain exactly three items");
        }
        let signature = decode_signature(&rlp.at(2)?)?;
        Ok(Self {
            period: rlp.val_at(0)?,
            block_hash: rlp.val_at(1)?,
            signature,
        })
    }

    /// Encodes the legacy Solidity-compatible pillar vote payload.
    ///
    /// Set `include_signature` to append `(r, vs)` after the period and block hash.
    pub fn encode_solidity(&self, include_signature: bool) -> Vec<u8> {
        let mut out = Vec::with_capacity(if include_signature {
            4 * WORD_SIZE
        } else {
            2 * WORD_SIZE
        });
        out.extend_from_slice(&u256_word(U256::from(self.period)));
        out.extend_from_slice(self.block_hash.as_bytes());
        if include_signature {
            let (r, vs) = compact_signature(&self.signature);
            out.extend_from_slice(&r);
            out.extend_from_slice(&vs);
        }
        out
    }

    /// Returns the EIP-2098 compact signature words used by legacy JSON.
    ///
    /// The high bit of `vs` carries recovery parity. This operation formats
    /// the signature without validating it.
    pub fn compact_signature_words(&self) -> ([u8; WORD_SIZE], [u8; WORD_SIZE]) {
        compact_signature(&self.signature)
    }

    /// Decodes the legacy Solidity-compatible pillar vote payload.
    ///
    /// Two words give an unsigned vote with a zeroed signature. Four words
    /// include a compact signature that expands to 65 bytes.
    pub fn decode_solidity(bytes: &[u8]) -> Result<Self> {
        ensure!(
            bytes.len() == 2 * WORD_SIZE || bytes.len() == 4 * WORD_SIZE,
            "pillar vote Solidity payload must contain two or four words"
        );
        let mut signature = [0u8; SIGNATURE_SIZE];
        if bytes.len() == 4 * WORD_SIZE {
            signature = expand_compact_signature(&bytes[2 * WORD_SIZE..4 * WORD_SIZE])?;
        }
        Ok(Self {
            period: u64_word(&bytes[0..WORD_SIZE])?,
            block_hash: H256::from_slice(&bytes[WORD_SIZE..2 * WORD_SIZE]),
            signature,
        })
    }

    /// Returns Keccak-256 of the signed or unsigned Solidity encoding.
    pub fn hash(&self, include_signature: bool) -> H256 {
        keccak256(&self.encode_solidity(include_signature))
    }

    /// Recovers the validator address that signed this pillar vote.
    ///
    /// Recovery uses the unsigned hash, `hash(false)`. Failure returns `None`.
    pub fn recover_voter_address(&self) -> Option<H160> {
        recover_address(&self.signature, &self.hash(false))
    }

    /// Returns whether this vote carries a recoverable nonzero signer address.
    ///
    /// Consensus must check eligibility and vote weight separately.
    pub fn verify_signature(&self) -> bool {
        self.recover_voter_address()
            .is_some_and(|address| address != H160::zero())
    }
}

/// Encodes `[block_hash, period, [signature...]]`. Supply at least one
/// vote. All votes must share the block hash and period.
pub fn encode_optimized_pillar_votes_bundle_rlp(votes: &[PillarVote]) -> Result<Vec<u8>> {
    let Some(reference_vote) = votes.last() else {
        bail!("optimized pillar votes bundle requires at least one vote");
    };
    ensure!(
        votes
            .iter()
            .all(|vote| vote.block_hash == reference_vote.block_hash
                && vote.period == reference_vote.period),
        "optimized pillar votes bundle requires matching period and block hash"
    );

    let mut stream = RlpStream::new_list(OPTIMIZED_PILLAR_VOTES_BUNDLE_RLP_FIELDS);
    stream.append(&reference_vote.block_hash);
    stream.append(&reference_vote.period);
    stream.begin_list(votes.len());
    for vote in votes {
        stream.append(&vote.signature.as_slice());
    }
    Ok(stream.out().to_vec())
}

/// Restores one vote per 65-byte signature, in bundle order. An empty
/// signature list decodes to an empty vector.
pub fn decode_optimized_pillar_votes_bundle_rlp(bytes: &[u8]) -> Result<Vec<PillarVote>> {
    let rlp = Rlp::new(bytes);
    if list_item_count(&rlp)? != OPTIMIZED_PILLAR_VOTES_BUNDLE_RLP_FIELDS {
        bail!("optimized pillar votes bundle RLP must contain exactly three items");
    }

    let block_hash: H256 = rlp.val_at(0)?;
    let period: u64 = rlp.val_at(1)?;
    let signatures = rlp.at(2)?;
    let mut votes = Vec::with_capacity(list_item_count(&signatures)?);
    for signature_rlp in signatures.iter() {
        let signature = decode_signature(&signature_rlp)?;
        votes.push(PillarVote {
            period,
            block_hash,
            signature,
        });
    }
    Ok(votes)
}

fn decode_signature(rlp: &Rlp<'_>) -> Result<[u8; SIGNATURE_SIZE]> {
    Ok(rlp.decoder().decode_value(|bytes| {
        bytes
            .try_into()
            .map_err(|_| rlp::DecoderError::RlpInvalidLength)
    })?)
}

fn compact_signature(signature: &[u8; SIGNATURE_SIZE]) -> ([u8; WORD_SIZE], [u8; WORD_SIZE]) {
    let mut r = [0u8; WORD_SIZE];
    r.copy_from_slice(&signature[..WORD_SIZE]);
    let mut vs = [0u8; WORD_SIZE];
    vs.copy_from_slice(&signature[WORD_SIZE..2 * WORD_SIZE]);
    if signature[64] & 1 == 1 {
        vs[0] |= 0x80;
    } else {
        vs[0] &= 0x7f;
    }
    (r, vs)
}

fn expand_compact_signature(compact_signature: &[u8]) -> Result<[u8; SIGNATURE_SIZE]> {
    ensure!(
        compact_signature.len() == COMPACT_SIGNATURE_SIZE,
        "compact signature must be 64 bytes"
    );
    let mut signature = [0u8; SIGNATURE_SIZE];
    signature[..WORD_SIZE].copy_from_slice(&compact_signature[..WORD_SIZE]);
    signature[WORD_SIZE..2 * WORD_SIZE].copy_from_slice(&compact_signature[WORD_SIZE..]);
    signature[64] = signature[WORD_SIZE] >> 7;
    signature[WORD_SIZE] &= 0x7f;
    Ok(signature)
}
