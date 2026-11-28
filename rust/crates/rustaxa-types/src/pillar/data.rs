//! Typed and raw pillar block data and the current pillar storage record.

use super::{
    PillarBlock, PillarVote, decode_optimized_pillar_votes_bundle_rlp,
    encode_optimized_pillar_votes_bundle_rlp,
};
use crate::final_chain::DposValidatorVoteCount;
use anyhow::{Result, bail, ensure};
use ethereum_types::H160;
use rlp::{Rlp, RlpStream};

const PILLAR_BLOCK_DATA_RLP_FIELDS: usize = 2;

const CURRENT_PILLAR_BLOCK_DATA_RLP_FIELDS: usize = 2;

/// Typed pillar block data payload.
///
/// C++ `PillarBlockData` is encoded as `[pillar_block_rlp,
/// optimized_pillar_votes_bundle_rlp]`. This type materializes the nested
/// block and optimized votes while preserving the same byte contract when
/// re-encoded.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PillarBlockData {
    /// Typed pillar block payload.
    pub pillar_block: PillarBlock,
    /// Materialized votes from the optimized pillar-votes bundle.
    pub pillar_votes: Vec<PillarVote>,
}

impl PillarBlockData {
    /// Encodes `[pillar_block_rlp, optimized_pillar_votes_bundle_rlp]`.
    pub fn encode_rlp(&self) -> Result<Vec<u8>> {
        let mut stream = RlpStream::new_list(PILLAR_BLOCK_DATA_RLP_FIELDS);
        stream.append_raw(&self.pillar_block.encode_rlp(), 1);
        stream.append_raw(
            &encode_optimized_pillar_votes_bundle_rlp(&self.pillar_votes)?,
            1,
        );
        Ok(stream.out().to_vec())
    }

    /// Decodes typed `PillarBlockData` from `[pillar_block, optimized_votes]`.
    ///
    /// The nested vote bundle uses the optimized C++ layout rather than a list
    /// of full `PillarVote` RLP objects.
    pub fn decode_rlp(bytes: &[u8]) -> Result<Self> {
        let raw = RawPillarBlockData::decode_rlp(bytes)?;
        Ok(Self {
            pillar_block: PillarBlock::decode_rlp(&raw.pillar_block_rlp)?,
            pillar_votes: decode_optimized_pillar_votes_bundle_rlp(&raw.pillar_votes_bundle_rlp)?,
        })
    }
}

/// Raw pillar block data RLP payload with preserved nested bytes.
///
/// This is useful for storage/transcript parity when a caller needs to inspect
/// or relay `PillarBlockData` without decoding the nested pillar block or votes.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct RawPillarBlockData {
    /// Raw canonical `PillarBlock` RLP bytes.
    pub pillar_block_rlp: Vec<u8>,
    /// Raw optimized pillar-votes bundle RLP bytes.
    pub pillar_votes_bundle_rlp: Vec<u8>,
}

impl RawPillarBlockData {
    /// Encodes `[pillar_block_rlp, optimized_pillar_votes_bundle_rlp]`.
    ///
    /// The nested values must already be valid RLP items. They are appended raw
    /// to preserve canonical bytes exactly rather than decode/re-encode them.
    pub fn encode_rlp(&self) -> Result<Vec<u8>> {
        ensure!(
            !self.pillar_block_rlp.is_empty(),
            "pillar block data requires non-empty pillar block RLP"
        );
        ensure!(
            !self.pillar_votes_bundle_rlp.is_empty(),
            "pillar block data requires non-empty pillar votes bundle RLP"
        );

        let mut stream = RlpStream::new_list(PILLAR_BLOCK_DATA_RLP_FIELDS);
        stream.append_raw(&self.pillar_block_rlp, 1);
        stream.append_raw(&self.pillar_votes_bundle_rlp, 1);
        Ok(stream.out().to_vec())
    }

    /// Decodes the outer two-item `PillarBlockData` shape while preserving bytes.
    pub fn decode_rlp(bytes: &[u8]) -> Result<Self> {
        let rlp = Rlp::new(bytes);
        if rlp.item_count()? != PILLAR_BLOCK_DATA_RLP_FIELDS {
            bail!("pillar block data RLP must contain exactly two items");
        }
        Ok(Self {
            pillar_block_rlp: rlp.at(0)?.as_raw().to_vec(),
            pillar_votes_bundle_rlp: rlp.at(1)?.as_raw().to_vec(),
        })
    }
}

/// Validator vote-count snapshot stored with current pillar block data.
///
/// The RLP shape mirrors C++ `state_api::ValidatorVoteCount`:
/// `[address, vote_count]`.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct ValidatorVoteCount {
    /// Validator account address.
    pub address: H160,
    /// Eligible vote count.
    pub vote_count: u64,
}

impl ValidatorVoteCount {
    /// Encodes `[address, vote_count]` with the legacy storage RLP shape.
    pub fn encode_rlp(&self) -> Vec<u8> {
        let mut stream = RlpStream::new_list(2);
        stream.append(&self.address);
        stream.append(&self.vote_count);
        stream.out().to_vec()
    }

    /// Decodes `[address, vote_count]` from the current pillar data snapshot.
    pub fn decode_rlp(bytes: &[u8]) -> Result<Self> {
        decode_validator_vote_count_rlp(&Rlp::new(bytes))
    }
}

impl From<DposValidatorVoteCount> for ValidatorVoteCount {
    fn from(value: DposValidatorVoteCount) -> Self {
        Self {
            address: H160::from_slice(&value.address),
            vote_count: value.vote_count,
        }
    }
}

impl From<ValidatorVoteCount> for DposValidatorVoteCount {
    fn from(value: ValidatorVoteCount) -> Self {
        Self {
            address: value.address.0,
            vote_count: value.vote_count,
        }
    }
}

/// Current pillar-chain state persisted by storage.
///
/// C++ stores this as `[pillar_block, vote_counts]`. It is separate from
/// `PillarBlockData`, which is the network/period-data shape containing a
/// pillar block plus optimized pillar-vote bundle.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct CurrentPillarBlockDataDb {
    /// Current in-progress pillar block.
    pub pillar_block: PillarBlock,
    /// Validator vote-count snapshot used to derive future deltas.
    pub vote_counts: Vec<ValidatorVoteCount>,
}

impl CurrentPillarBlockDataDb {
    /// Encodes `[pillar_block, vote_counts]` with the legacy storage RLP shape.
    pub fn encode_rlp(&self) -> Vec<u8> {
        let mut stream = RlpStream::new_list(CURRENT_PILLAR_BLOCK_DATA_RLP_FIELDS);
        stream.append_raw(&self.pillar_block.encode_rlp(), 1);
        stream.begin_list(self.vote_counts.len());
        for vote_count in &self.vote_counts {
            stream.append_raw(&vote_count.encode_rlp(), 1);
        }
        stream.out().to_vec()
    }

    /// Decodes `[pillar_block, vote_counts]` from current pillar storage bytes.
    pub fn decode_rlp(bytes: &[u8]) -> Result<Self> {
        let rlp = Rlp::new(bytes);
        if rlp.item_count()? != CURRENT_PILLAR_BLOCK_DATA_RLP_FIELDS {
            bail!("current pillar block data RLP must contain exactly two items");
        }
        let vote_counts_rlp = rlp.at(1)?;
        let mut vote_counts = Vec::with_capacity(vote_counts_rlp.item_count()?);
        for vote_count_rlp in vote_counts_rlp.iter() {
            vote_counts.push(decode_validator_vote_count_rlp(&vote_count_rlp)?);
        }
        Ok(Self {
            pillar_block: PillarBlock::decode_rlp(rlp.at(0)?.as_raw())?,
            vote_counts,
        })
    }
}

fn decode_validator_vote_count_rlp(rlp: &Rlp<'_>) -> Result<ValidatorVoteCount> {
    if rlp.item_count()? != 2 {
        bail!("validator vote-count RLP must contain exactly two items");
    }
    Ok(ValidatorVoteCount {
        address: rlp.val_at(0)?,
        vote_count: rlp.val_at(1)?,
    })
}
