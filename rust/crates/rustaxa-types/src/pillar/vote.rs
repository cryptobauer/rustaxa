//! Pillar votes, signature recovery, and the shared-fields RLP bundle.

use super::{WORD_SIZE, keccak256, u64_word, u256_word};
use anyhow::{Result, bail, ensure};
use ethereum_types::{H160, H256, U256};
use rlp::{Rlp, RlpStream};

const PILLAR_VOTE_RLP_FIELDS: usize = 3;

const OPTIMIZED_PILLAR_VOTES_BUNDLE_RLP_FIELDS: usize = 3;

const SIGNATURE_SIZE: usize = 65;
const COMPACT_SIGNATURE_SIZE: usize = 64;

/// Minimal pillar vote shape used by canonical vote and optimized bundle codecs.
///
/// RLP stores the full 65-byte signature; Solidity compatibility encoding
/// stores compact EIP-2098 `(r, vs)` words. The type also owns deterministic
/// author recovery because the signed/unsigned hash contract is part of the
/// canonical pillar-vote byte format.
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
    /// Encodes `[period, block_hash, signature]` with the standard C++ RLP shape.
    pub fn encode_rlp(&self) -> Vec<u8> {
        let mut stream = RlpStream::new_list(PILLAR_VOTE_RLP_FIELDS);
        stream.append(&self.period);
        stream.append(&self.block_hash);
        stream.append(&self.signature.as_slice());
        stream.out().to_vec()
    }

    /// Decodes `[period, block_hash, signature]` from standard pillar vote RLP.
    ///
    /// The signature must be the full recoverable 65-byte signature used by
    /// C++ `sig_t`.
    pub fn decode_rlp(bytes: &[u8]) -> Result<Self> {
        let rlp = Rlp::new(bytes);
        if rlp.item_count()? != PILLAR_VOTE_RLP_FIELDS {
            bail!("pillar vote RLP must contain exactly three items");
        }
        let signature_bytes = rlp.at(2)?.data()?;
        ensure!(
            signature_bytes.len() == SIGNATURE_SIZE,
            "pillar vote RLP signature must be 65 bytes"
        );
        let mut signature = [0u8; SIGNATURE_SIZE];
        signature.copy_from_slice(signature_bytes);
        Ok(Self {
            period: rlp.val_at(0)?,
            block_hash: rlp.val_at(1)?,
            signature,
        })
    }

    /// Encodes the legacy Solidity-compatible pillar vote payload.
    ///
    /// With `include_signature = true`, the signature is compacted to the EIP-2098
    /// `(r, vs)` pair used by C++ `CompactSignatureStruct`. With
    /// `include_signature = false`, only `[period, block_hash]` is emitted.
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
    /// Outputs:
    /// - `r`: the first 32 bytes of the recoverable signature.
    /// - `vs`: the second 32 bytes with recovery parity encoded in the high
    ///   bit, matching C++ `CompactSignatureStruct`.
    ///
    /// Edge behavior:
    /// - This is a pure formatting helper and does not validate the signature.
    ///   Public/query adapters use it to preserve existing JSON for stored
    ///   pillar votes.
    pub fn compact_signature_words(&self) -> ([u8; WORD_SIZE], [u8; WORD_SIZE]) {
        compact_signature(&self.signature)
    }

    /// Decodes the legacy Solidity-compatible pillar vote payload.
    ///
    /// Two-word payloads carry no signature and return a zeroed signature. Four
    /// word payloads decode the compact `(r, vs)` form back into the 65-byte C++
    /// recoverable signature layout.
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

    /// Returns the legacy pillar vote hash.
    ///
    /// C++ computes `sha3(encodeSolidity(include_signature))`; callers choose
    /// the unsigned or signed form with `include_signature`.
    pub fn hash(&self, include_signature: bool) -> H256 {
        keccak256(&self.encode_solidity(include_signature))
    }

    /// Recovers the validator address that signed this pillar vote.
    ///
    /// The signed message is the legacy unsigned pillar-vote hash,
    /// `hash(false)`, and the signature is the 65-byte recoverable ECDSA
    /// signature stored in C++ `sig_t` order. Invalid signatures return `None`
    /// so callers can treat peer-supplied malformed votes as ordinary
    /// validation failures instead of panics or transport errors.
    pub fn recover_voter_address(&self) -> Option<H160> {
        recover_address(&self.signature, &self.hash(false))
    }

    /// Returns whether this vote carries a recoverable nonzero signer address.
    ///
    /// This mirrors the C++ `Vote::verifyVote()` contract: successful public-key
    /// recovery is the validity check. The recovered address is not checked
    /// against DPoS state here; consensus callers must perform eligibility and
    /// weight lookups separately for the vote period.
    pub fn verify_signature(&self) -> bool {
        self.recover_voter_address()
            .is_some_and(|address| address != H160::zero())
    }
}

/// Encodes C++'s optimized pillar-votes bundle layout.
///
/// The bundle is `[block_hash, period, [signature...]]`; it intentionally does
/// not contain full `PillarVote` RLP objects. All votes must target the same
/// block hash and period because those values are stored once at bundle level.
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

/// Decodes C++'s optimized pillar-votes bundle layout into per-vote records.
///
/// Each signature item must be exactly 65 bytes, matching the C++ `sig_t`
/// recoverable signature shape.
pub fn decode_optimized_pillar_votes_bundle_rlp(bytes: &[u8]) -> Result<Vec<PillarVote>> {
    let rlp = Rlp::new(bytes);
    if rlp.item_count()? != OPTIMIZED_PILLAR_VOTES_BUNDLE_RLP_FIELDS {
        bail!("optimized pillar votes bundle RLP must contain exactly three items");
    }

    let block_hash: H256 = rlp.val_at(0)?;
    let period: u64 = rlp.val_at(1)?;
    let signatures = rlp.at(2)?;
    let mut votes = Vec::with_capacity(signatures.item_count()?);
    for signature_rlp in signatures.iter() {
        let signature_bytes = signature_rlp.data()?;
        if signature_bytes.len() != SIGNATURE_SIZE {
            bail!("optimized pillar vote signature must be 65 bytes");
        }
        let mut signature = [0u8; SIGNATURE_SIZE];
        signature.copy_from_slice(signature_bytes);
        votes.push(PillarVote {
            period,
            block_hash,
            signature,
        });
    }
    Ok(votes)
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

fn recover_address(signature: &[u8; SIGNATURE_SIZE], message_hash: &H256) -> Option<H160> {
    use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};

    if signature[64] > 3 {
        return None;
    }
    let recovery_id = RecoveryId::try_from(signature[64]).ok()?;
    let signature = Signature::try_from(&signature[..64]).ok()?;
    let recovered_key =
        VerifyingKey::recover_from_prehash(message_hash.as_bytes(), &signature, recovery_id)
            .ok()?;
    let uncompressed = recovered_key.to_encoded_point(false);
    let public_key_hash = keccak256(&uncompressed.as_bytes()[1..]);
    Some(H160::from_slice(&public_key_hash.as_bytes()[12..]))
}
