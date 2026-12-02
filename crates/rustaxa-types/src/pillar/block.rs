//! Pillar blocks, validator vote-count changes, and their canonical encodings.

#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

use super::{WORD_SIZE, u64_word, u256_word};
use crate::codec::rlp::list_item_count;
use crate::crypto::keccak256;
use anyhow::{Context, Result, bail, ensure};
use ethereum_types::{H160, H256, U256};
use rlp::{Rlp, RlpStream};

const PILLAR_BLOCK_START_PREFIX: u64 = 32;
const PILLAR_BLOCK_STATIC_FIELDS: usize = 5;
const PILLAR_BLOCK_CHANGE_FIELDS: usize = 2;
const PILLAR_BLOCK_RLP_FIELDS: usize = 6;

/// Validator vote-count delta carried by a pillar block.
///
/// The address is encoded in canonical Ethereum/Taraxa byte order. The
/// `vote_count_change` value mirrors the C++ `int32_t` field and may be
/// positive or negative. RLP uses Aleth's legacy signed-integer convention,
/// while Solidity compatibility encoding uses a sign-extended 256-bit word.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct ValidatorVoteCountChange {
    /// Validator account address whose vote count changed.
    pub address: H160,
    /// Signed vote-count delta since the previous pillar block.
    pub vote_count_change: i32,
}

impl ValidatorVoteCountChange {
    /// Encodes `[address, vote_count_change]` with the legacy C++ RLP shape.
    ///
    /// Negative signed integers are encoded the same way as Aleth `RLPStream`:
    /// a one-item RLP list containing the absolute value.
    pub fn encode_rlp(&self) -> Vec<u8> {
        let mut stream = RlpStream::new();
        self.append_rlp(&mut stream);
        stream.out().to_vec()
    }

    fn append_rlp(&self, stream: &mut RlpStream) {
        stream.begin_list(2);
        stream.append(&self.address);
        append_signed_i32_rlp(stream, self.vote_count_change);
    }

    /// Decodes `[address, vote_count_change]` from legacy pillar-block RLP.
    ///
    /// The signed delta accepts the C++ negative-integer form and rejects values
    /// outside the `int32_t` domain used by `PillarBlock`.
    pub fn decode_rlp(bytes: &[u8]) -> Result<Self> {
        decode_vote_count_change_rlp(&Rlp::new(bytes))
    }
}

/// Deterministic pillar block payload used by pillar-chain and bridge logic.
///
/// This type models the byte-stable fields from C++ `PillarBlock` without
/// owning manager/network/storage behavior. Its compatibility methods preserve
/// the existing RLP, Solidity payload, and hash contracts: the block hash is
/// Keccak256 over `encode_solidity()`, and vote-count deltas are emitted in
/// caller-owned order.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PillarBlock {
    /// PBFT period this pillar block summarizes.
    pub period: u64,
    /// FinalChain state root for the pillar block period.
    pub state_root: H256,
    /// Previous pillar block hash, forming the pillar chain.
    pub previous_pillar_block_hash: H256,
    /// Bridge root recorded for the bridge epoch.
    pub bridge_root: H256,
    /// Bridge epoch number.
    pub epoch: U256,
    /// Ordered validator vote-count deltas.
    pub validator_vote_count_changes: Vec<ValidatorVoteCountChange>,
}

impl PillarBlock {
    /// Encodes the canonical six-field `PillarBlock` RLP.
    ///
    /// Field order matches C++ `RLP_FIELDS_DEFINE(PillarBlock, ...)`:
    /// `period`, `state_root`, `previous_pillar_block_hash`, `bridge_root`,
    /// `epoch`, and `validator_vote_count_changes`.
    pub fn encode_rlp(&self) -> Vec<u8> {
        let mut stream = RlpStream::new_list(PILLAR_BLOCK_RLP_FIELDS);
        stream.append(&self.period);
        stream.append(&self.state_root);
        stream.append(&self.previous_pillar_block_hash);
        stream.append(&self.bridge_root);
        stream.append(&self.epoch);
        stream.begin_list(self.validator_vote_count_changes.len());
        for change in &self.validator_vote_count_changes {
            change.append_rlp(&mut stream);
        }
        stream.out().to_vec()
    }

    /// Decodes the canonical six-field `PillarBlock` RLP.
    ///
    /// Invalid field counts and out-of-range signed deltas are reported as
    /// errors instead of being coerced, keeping malformed storage/network bytes
    /// visible to future Rust callers.
    pub fn decode_rlp(bytes: &[u8]) -> Result<Self> {
        let rlp = Rlp::new(bytes);
        if list_item_count(&rlp)? != PILLAR_BLOCK_RLP_FIELDS {
            bail!("pillar block RLP must contain exactly six items");
        }

        let changes_rlp = rlp.at(5)?;
        let mut validator_vote_count_changes = Vec::with_capacity(list_item_count(&changes_rlp)?);
        for change_rlp in changes_rlp.iter() {
            validator_vote_count_changes.push(decode_vote_count_change_rlp(&change_rlp)?);
        }

        Ok(Self {
            period: rlp.val_at(0)?,
            state_root: rlp.val_at(1)?,
            previous_pillar_block_hash: rlp.val_at(2)?,
            bridge_root: rlp.val_at(3)?,
            epoch: rlp.val_at(4)?,
            validator_vote_count_changes,
        })
    }

    /// Encodes the pillar block with the legacy Solidity-compatible layout.
    ///
    /// The layout matches C++ `PillarBlock::encodeSolidity()`:
    /// `[start_prefix, period, state_root, previous_hash, bridge_root, epoch,
    /// changes_offset, changes_len, [address, signed_delta]...]`, where each
    /// entry is a 32-byte ABI word and signed deltas are sign-extended.
    pub fn encode_solidity(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(
            (1 + PILLAR_BLOCK_STATIC_FIELDS
                + PILLAR_BLOCK_CHANGE_FIELDS
                + (self.validator_vote_count_changes.len() * PILLAR_BLOCK_CHANGE_FIELDS))
                * WORD_SIZE,
        );

        out.extend_from_slice(&u256_word(U256::from(PILLAR_BLOCK_START_PREFIX)));
        out.extend_from_slice(&u256_word(U256::from(self.period)));
        out.extend_from_slice(self.state_root.as_bytes());
        out.extend_from_slice(self.previous_pillar_block_hash.as_bytes());
        out.extend_from_slice(self.bridge_root.as_bytes());
        out.extend_from_slice(&u256_word(self.epoch));

        let changes_offset = (1 + PILLAR_BLOCK_STATIC_FIELDS) * WORD_SIZE;
        out.extend_from_slice(&u256_word(U256::from(changes_offset)));
        out.extend_from_slice(&u256_word(U256::from(
            self.validator_vote_count_changes.len(),
        )));

        for change in &self.validator_vote_count_changes {
            out.extend_from_slice(&address_word(change.address));
            out.extend_from_slice(&signed_i32_word(change.vote_count_change));
        }

        out
    }

    /// Decodes the legacy Solidity-compatible pillar block payload.
    ///
    /// The decoder validates the fixed offset, dynamic array length, and signed
    /// delta word shape so malformed bridge payloads cannot be mistaken for
    /// canonical pillar block data.
    pub fn decode_solidity(bytes: &[u8]) -> Result<Self> {
        ensure!(
            bytes.len()
                >= (1 + PILLAR_BLOCK_STATIC_FIELDS + PILLAR_BLOCK_CHANGE_FIELDS) * WORD_SIZE,
            "pillar block Solidity payload is too short"
        );
        ensure!(
            bytes.len().is_multiple_of(WORD_SIZE),
            "pillar block Solidity payload length must be word-aligned"
        );

        let start_prefix = u64_word(&bytes[0..WORD_SIZE])?;
        ensure!(
            start_prefix == PILLAR_BLOCK_START_PREFIX,
            "invalid pillar block Solidity start prefix"
        );

        let changes_offset = usize_word(&bytes[6 * WORD_SIZE..7 * WORD_SIZE])?;
        ensure!(
            changes_offset == (1 + PILLAR_BLOCK_STATIC_FIELDS) * WORD_SIZE,
            "invalid pillar block vote-count changes offset"
        );
        let changes_len = usize_word(&bytes[7 * WORD_SIZE..8 * WORD_SIZE])?;
        let expected_words = changes_len
            .checked_mul(PILLAR_BLOCK_CHANGE_FIELDS)
            .and_then(|dynamic_words| {
                (1 + PILLAR_BLOCK_STATIC_FIELDS + PILLAR_BLOCK_CHANGE_FIELDS)
                    .checked_add(dynamic_words)
            })
            .context("pillar block Solidity changes length overflows usize")?;
        let expected_len = expected_words
            .checked_mul(WORD_SIZE)
            .context("pillar block Solidity payload length overflows usize")?;
        ensure!(
            bytes.len() == expected_len,
            "pillar block Solidity payload length does not match changes length"
        );

        let mut validator_vote_count_changes = Vec::with_capacity(changes_len);
        let mut offset = 8 * WORD_SIZE;
        for _ in 0..changes_len {
            let address = h160_word(&bytes[offset..offset + WORD_SIZE])?;
            let vote_count_change =
                signed_i32_from_word(&bytes[offset + WORD_SIZE..offset + (2 * WORD_SIZE)])?;
            validator_vote_count_changes.push(ValidatorVoteCountChange {
                address,
                vote_count_change,
            });
            offset += PILLAR_BLOCK_CHANGE_FIELDS * WORD_SIZE;
        }

        Ok(Self {
            period: u64_word(&bytes[WORD_SIZE..2 * WORD_SIZE])?,
            state_root: H256::from_slice(&bytes[2 * WORD_SIZE..3 * WORD_SIZE]),
            previous_pillar_block_hash: H256::from_slice(&bytes[3 * WORD_SIZE..4 * WORD_SIZE]),
            bridge_root: H256::from_slice(&bytes[4 * WORD_SIZE..5 * WORD_SIZE]),
            epoch: U256::from_big_endian(&bytes[5 * WORD_SIZE..6 * WORD_SIZE]),
            validator_vote_count_changes,
        })
    }

    /// Returns the legacy pillar block hash.
    ///
    /// C++ computes this lazily as `dev::sha3(encodeSolidity())`; Rust keeps the
    /// same definition and leaves caching to future call sites that need it.
    pub fn hash(&self) -> H256 {
        keccak256(&self.encode_solidity())
    }
}

fn address_word(address: H160) -> [u8; WORD_SIZE] {
    let mut out = [0u8; WORD_SIZE];
    out[12..].copy_from_slice(address.as_bytes());
    out
}

fn signed_i32_word(value: i32) -> [u8; WORD_SIZE] {
    let mut out = if value < 0 {
        [0xffu8; WORD_SIZE]
    } else {
        [0u8; WORD_SIZE]
    };
    out[WORD_SIZE - 4..].copy_from_slice(&value.to_be_bytes());
    out
}

fn signed_i32_from_word(word: &[u8]) -> Result<i32> {
    ensure!(word.len() == WORD_SIZE, "signed int word must be 32 bytes");
    let mut low = [0u8; 4];
    low.copy_from_slice(&word[WORD_SIZE - 4..]);
    let value = i32::from_be_bytes(low);
    let expected_prefix = if value < 0 { 0xff } else { 0x00 };
    ensure!(
        word[..WORD_SIZE - 4]
            .iter()
            .all(|byte| *byte == expected_prefix),
        "signed int word is not canonical int32 sign extension"
    );
    Ok(value)
}

fn append_signed_i32_rlp(stream: &mut RlpStream, value: i32) {
    if value < 0 {
        stream.begin_list(1);
    }
    stream.append(&value.unsigned_abs());
}

fn decode_signed_i32_rlp(rlp: &Rlp<'_>) -> Result<i32> {
    if rlp.is_list() {
        ensure!(
            list_item_count(rlp)? == 1,
            "negative signed RLP integer must be a one-item list"
        );
        let magnitude: u32 = rlp.val_at(0)?;
        if magnitude == i32::MIN.unsigned_abs() {
            return Ok(i32::MIN);
        }
        let magnitude = i32::try_from(magnitude)
            .map_err(|_| anyhow::anyhow!("negative signed RLP integer is outside int32 range"))?;
        Ok(-magnitude)
    } else {
        let value: u32 = rlp.as_val()?;
        i32::try_from(value)
            .map_err(|_| anyhow::anyhow!("positive signed RLP integer is outside int32 range"))
    }
}

fn usize_word(word: &[u8]) -> Result<usize> {
    let value = u64_word(word)?;
    usize::try_from(value).context("word value does not fit usize")
}

fn h160_word(word: &[u8]) -> Result<H160> {
    ensure!(word.len() == WORD_SIZE, "address word must be 32 bytes");
    ensure!(
        word[..12].iter().all(|byte| *byte == 0),
        "address word has non-zero padding"
    );
    Ok(H160::from_slice(&word[12..]))
}

fn decode_vote_count_change_rlp(rlp: &Rlp<'_>) -> Result<ValidatorVoteCountChange> {
    if list_item_count(rlp)? != 2 {
        bail!("validator vote-count change RLP must contain exactly two items");
    }
    Ok(ValidatorVoteCountChange {
        address: rlp.val_at(0)?,
        vote_count_change: decode_signed_i32_rlp(&rlp.at(1)?)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_pillar_block_encodes_dynamic_array_header_without_entries() {
        let block = PillarBlock {
            period: 123,
            state_root: H256::from_low_u64_be(456),
            previous_pillar_block_hash: H256::from_low_u64_be(789),
            bridge_root: H256::from_low_u64_be(789),
            epoch: 0.into(),
            validator_vote_count_changes: Vec::new(),
        };

        let encoded = block.encode_solidity();

        assert_eq!(
            encoded.len(),
            (1 + PILLAR_BLOCK_STATIC_FIELDS + 2) * WORD_SIZE
        );
        assert_eq!(
            &encoded[6 * WORD_SIZE..7 * WORD_SIZE],
            &u256_word(U256::from(192usize))
        );
        assert_eq!(
            &encoded[7 * WORD_SIZE..8 * WORD_SIZE],
            &u256_word(U256::zero())
        );
        assert_eq!(PillarBlock::decode_solidity(&encoded).unwrap(), block);
    }
}
