//! Finalized block numbers, log blooms, and block header construction.

use super::{DposTokenAmount, FinalChainGas};
use crate::pbft::PbftBlockMetadata;
use anyhow::{Result, anyhow};
use ethereum_types::{H160, H256};

/// Canonical byte width of an Ethereum/FinalChain log bloom.
pub const FINAL_CHAIN_LOG_BLOOM_BYTES: usize = 256;

/// Typed identity of a finalized FinalChain block.
///
/// This domain value is intentionally not an arithmetic newtype: callers must
/// choose checked or saturating distance operations explicitly at lifecycle
/// boundaries. Conversion to the raw `u64` representation is reserved for
/// storage, wire, and CXX/public compatibility edges.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FinalChainBlockNumber(u64);

impl FinalChainBlockNumber {
    /// Genesis block number.
    pub const GENESIS: Self = Self(0);
    /// Largest representable FinalChain block number.
    pub const MAX: Self = Self(u64::MAX);

    /// Wraps a raw FinalChain block number at a compatibility boundary.
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the raw block number for storage, wire, or FFI conversion.
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Reports whether this is the genesis block.
    pub const fn is_genesis(self) -> bool {
        self.0 == 0
    }

    /// Advances one block, returning `None` at `MAX`.
    pub const fn checked_next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }

    /// Adds a non-negative block distance, returning `None` on overflow.
    pub const fn checked_add_distance(self, distance: u64) -> Option<Self> {
        match self.0.checked_add(distance) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }

    /// Subtracts a block distance, returning `None` on underflow.
    pub const fn checked_sub_distance(self, distance: u64) -> Option<Self> {
        match self.0.checked_sub(distance) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }

    /// Subtracts a block distance, clamping at genesis on underflow.
    pub const fn saturating_sub_distance(self, distance: u64) -> Self {
        Self(self.0.saturating_sub(distance))
    }
}

impl From<u64> for FinalChainBlockNumber {
    fn from(value: u64) -> Self {
        Self::new(value)
    }
}

impl From<FinalChainBlockNumber> for u64 {
    fn from(value: FinalChainBlockNumber) -> Self {
        value.as_u64()
    }
}

/// Error returned when a byte slice cannot form a fixed-width log bloom.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FinalChainLogBloomLengthError {
    actual: usize,
}

impl FinalChainLogBloomLengthError {
    /// Returns the rejected slice length.
    pub const fn actual(self) -> usize {
        self.actual
    }
}

impl std::fmt::Display for FinalChainLogBloomLengthError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "FinalChain log bloom has {} bytes, expected {FINAL_CHAIN_LOG_BLOOM_BYTES}",
            self.actual
        )
    }
}

impl std::error::Error for FinalChainLogBloomLengthError {}

/// Fixed-width FinalChain log bloom used by headers and bloom indexes.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct FinalChainLogBloom([u8; FINAL_CHAIN_LOG_BLOOM_BYTES]);

impl FinalChainLogBloom {
    /// All-zero bloom used by empty blocks and uninitialized index chunks.
    pub const ZERO: Self = Self([0; FINAL_CHAIN_LOG_BLOOM_BYTES]);
    /// Wraps a bloom whose width is proven by its array type.
    pub const fn new(bytes: [u8; FINAL_CHAIN_LOG_BLOOM_BYTES]) -> Self {
        Self(bytes)
    }
    /// Borrows the fixed-width bloom bytes.
    pub const fn as_bytes(&self) -> &[u8; FINAL_CHAIN_LOG_BLOOM_BYTES] {
        &self.0
    }
    /// Mutably borrows the fixed-width bloom bytes.
    pub const fn as_mut_bytes(&mut self) -> &mut [u8; FINAL_CHAIN_LOG_BLOOM_BYTES] {
        &mut self.0
    }
    /// Consumes the wrapper and returns its byte array.
    pub const fn into_bytes(self) -> [u8; FINAL_CHAIN_LOG_BLOOM_BYTES] {
        self.0
    }
}

impl Default for FinalChainLogBloom {
    fn default() -> Self {
        Self::ZERO
    }
}
impl From<[u8; FINAL_CHAIN_LOG_BLOOM_BYTES]> for FinalChainLogBloom {
    fn from(bytes: [u8; FINAL_CHAIN_LOG_BLOOM_BYTES]) -> Self {
        Self::new(bytes)
    }
}
impl From<FinalChainLogBloom> for [u8; FINAL_CHAIN_LOG_BLOOM_BYTES] {
    fn from(bloom: FinalChainLogBloom) -> Self {
        bloom.into_bytes()
    }
}
impl TryFrom<&[u8]> for FinalChainLogBloom {
    type Error = FinalChainLogBloomLengthError;
    fn try_from(bytes: &[u8]) -> Result<Self, Self::Error> {
        let array = <[u8; FINAL_CHAIN_LOG_BLOOM_BYTES]>::try_from(bytes).map_err(|_| {
            FinalChainLogBloomLengthError {
                actual: bytes.len(),
            }
        })?;
        Ok(Self::new(array))
    }
}
impl AsRef<[u8]> for FinalChainLogBloom {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}
impl AsMut<[u8]> for FinalChainLogBloom {
    fn as_mut(&mut self) -> &mut [u8] {
        &mut self.0
    }
}

/// Seven fields persisted for each finalized block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredFinalChainBlockHeader {
    pub parent_hash: H256,
    pub state_root: H256,
    pub transactions_root: H256,
    pub receipts_root: H256,
    pub log_bloom: FinalChainLogBloom,
    pub gas_used: FinalChainGas,
    /// Actual fungible DPoS reward minted into this block.
    pub total_reward: DposTokenAmount,
}

impl StoredFinalChainBlockHeader {
    /// Combines the stored fields with the block identity and PBFT metadata.
    /// Without PBFT metadata, uses the genesis timestamp, zero author, and empty extra data.
    pub fn materialize(&self, context: BlockHeaderContext<'_>) -> FinalChainBlockHeader {
        FinalChainBlockHeader {
            hash: context.hash,
            parent_hash: self.parent_hash,
            author: context.pbft.map(|pbft| pbft.author).unwrap_or_default(),
            state_root: self.state_root,
            transactions_root: self.transactions_root,
            receipts_root: self.receipts_root,
            log_bloom: self.log_bloom,
            number: context.block_number,
            gas_limit: context.block_gas_limit,
            gas_used: self.gas_used,
            timestamp: context
                .pbft
                .map(|pbft| pbft.timestamp)
                .unwrap_or(context.genesis_timestamp),
            total_reward: self.total_reward,
            extra_data: context
                .pbft
                .map(|pbft| pbft.extra_data.clone())
                .unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct BlockHeaderContext<'a> {
    pub hash: H256,
    pub pbft: Option<&'a PbftBlockMetadata>,
    pub block_number: FinalChainBlockNumber,
    pub block_gas_limit: FinalChainGas,
    pub genesis_timestamp: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinalChainBlockHeader {
    pub hash: H256,
    pub parent_hash: H256,
    pub author: H160,
    pub state_root: H256,
    pub transactions_root: H256,
    pub receipts_root: H256,
    pub log_bloom: FinalChainLogBloom,
    pub number: FinalChainBlockNumber,
    pub gas_limit: FinalChainGas,
    pub gas_used: FinalChainGas,
    pub timestamp: u64,
    /// Actual fungible DPoS reward minted into this block.
    pub total_reward: DposTokenAmount,
    pub extra_data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct FinalChainBlockHeaderBuilder<'a> {
    stored_header: &'a StoredFinalChainBlockHeader,
    hash: Option<H256>,
    pbft: Option<&'a PbftBlockMetadata>,
    block_number: Option<FinalChainBlockNumber>,
    block_gas_limit: Option<FinalChainGas>,
    genesis_timestamp: Option<u64>,
}

impl<'a> FinalChainBlockHeaderBuilder<'a> {
    pub fn new(stored_header: &'a StoredFinalChainBlockHeader) -> Self {
        Self {
            stored_header,
            hash: None,
            pbft: None,
            block_number: None,
            block_gas_limit: None,
            genesis_timestamp: None,
        }
    }

    pub fn hash(mut self, hash: H256) -> Self {
        self.hash = Some(hash);
        self
    }

    pub fn pbft(mut self, pbft: Option<&'a PbftBlockMetadata>) -> Self {
        self.pbft = pbft;
        self
    }

    pub fn block_number(mut self, block_number: FinalChainBlockNumber) -> Self {
        self.block_number = Some(block_number);
        self
    }

    pub fn block_gas_limit(mut self, block_gas_limit: FinalChainGas) -> Self {
        self.block_gas_limit = Some(block_gas_limit);
        self
    }

    pub fn genesis_timestamp(mut self, genesis_timestamp: u64) -> Self {
        self.genesis_timestamp = Some(genesis_timestamp);
        self
    }

    /// Builds a header or returns an error for the first missing required field.
    pub fn build(self) -> Result<FinalChainBlockHeader> {
        let hash = self
            .hash
            .ok_or_else(|| anyhow!("missing block header hash"))?;
        let block_gas_limit = self
            .block_gas_limit
            .ok_or_else(|| anyhow!("missing block gas limit"))?;
        let genesis_timestamp = self
            .genesis_timestamp
            .ok_or_else(|| anyhow!("missing genesis timestamp"))?;
        let block_number = self
            .block_number
            .ok_or_else(|| anyhow!("missing final-chain block number"))?;
        Ok(self.stored_header.materialize(BlockHeaderContext {
            hash,
            pbft: self.pbft,
            block_number,
            block_gas_limit,
            genesis_timestamp,
        }))
    }
}

#[cfg(test)]
mod log_bloom_tests {
    use super::{FINAL_CHAIN_LOG_BLOOM_BYTES, FinalChainLogBloom};

    #[test]
    fn log_bloom_enforces_exact_width() {
        let exact = [0xabu8; FINAL_CHAIN_LOG_BLOOM_BYTES];
        assert_eq!(
            FinalChainLogBloom::try_from(exact.as_slice())
                .unwrap()
                .into_bytes(),
            exact
        );
        assert_eq!(
            FinalChainLogBloom::try_from(&exact[..FINAL_CHAIN_LOG_BLOOM_BYTES - 1])
                .unwrap_err()
                .actual(),
            255
        );
        let oversized = [0u8; FINAL_CHAIN_LOG_BLOOM_BYTES + 1];
        assert_eq!(
            FinalChainLogBloom::try_from(oversized.as_slice())
                .unwrap_err()
                .actual(),
            257
        );
    }

    #[test]
    fn log_bloom_zero_array_and_mutation_are_explicit() {
        assert_eq!(
            FinalChainLogBloom::ZERO.as_bytes(),
            &[0; FINAL_CHAIN_LOG_BLOOM_BYTES]
        );
        let mut bloom = FinalChainLogBloom::new([0; FINAL_CHAIN_LOG_BLOOM_BYTES]);
        bloom.as_mut_bytes()[17] = 0x80;
        assert_eq!(bloom.as_ref()[17], 0x80);
        let array: [u8; FINAL_CHAIN_LOG_BLOOM_BYTES] = bloom.into();
        assert_eq!(array[17], 0x80);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ethereum_types::U256;

    #[test]
    fn block_number_requires_explicit_checked_distance() {
        let genesis = FinalChainBlockNumber::GENESIS;
        assert!(genesis.is_genesis());
        assert_eq!(genesis.checked_next(), Some(FinalChainBlockNumber::new(1)));
        assert_eq!(genesis.checked_sub_distance(1), None);
        assert_eq!(genesis.saturating_sub_distance(1), genesis);
        assert_eq!(FinalChainBlockNumber::MAX.checked_next(), None);
        assert_eq!(
            FinalChainBlockNumber::new(7).checked_add_distance(5),
            Some(12.into())
        );
        assert_eq!(
            FinalChainBlockNumber::new(7).checked_sub_distance(5),
            Some(2.into())
        );
        assert_eq!(u64::from(FinalChainBlockNumber::new(42)), 42);
    }

    #[test]
    fn builder_materializes_genesis_header_defaults() {
        let stored_header = StoredFinalChainBlockHeader {
            parent_hash: H256::from_low_u64_be(1),
            state_root: H256::from_low_u64_be(2),
            transactions_root: H256::from_low_u64_be(3),
            receipts_root: H256::from_low_u64_be(4),
            log_bloom: FinalChainLogBloom::ZERO,
            gas_used: 5.into(),
            total_reward: DposTokenAmount::from(U256::from(6u64)),
        };

        let header = FinalChainBlockHeaderBuilder::new(&stored_header)
            .hash(H256::from_low_u64_be(99))
            .block_number(FinalChainBlockNumber::GENESIS)
            .block_gas_limit(1000.into())
            .genesis_timestamp(1234)
            .build()
            .unwrap();

        assert_eq!(header.parent_hash, stored_header.parent_hash);
        assert_eq!(header.author, H160::zero());
        assert_eq!(header.number, FinalChainBlockNumber::GENESIS);
        assert_eq!(header.gas_limit.as_u64(), 1000);
        assert_eq!(header.gas_used, stored_header.gas_used);
        assert_eq!(header.timestamp, 1234);
        assert_eq!(header.total_reward, stored_header.total_reward);
        assert!(header.extra_data.is_empty());
    }

    #[test]
    fn builder_reports_missing_required_fields() {
        let stored_header = StoredFinalChainBlockHeader {
            parent_hash: H256::from_low_u64_be(1),
            state_root: H256::from_low_u64_be(2),
            transactions_root: H256::from_low_u64_be(3),
            receipts_root: H256::from_low_u64_be(4),
            log_bloom: FinalChainLogBloom::ZERO,
            gas_used: 5.into(),
            total_reward: DposTokenAmount::from(U256::from(6u64)),
        };

        let err = FinalChainBlockHeaderBuilder::new(&stored_header)
            .block_gas_limit(1000.into())
            .genesis_timestamp(1234)
            .build()
            .unwrap_err();

        assert!(err.to_string().contains("missing block header hash"));
    }
}
