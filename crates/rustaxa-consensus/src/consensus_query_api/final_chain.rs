//! Reads historic FinalChain state, DPoS data, and bloom indexes.

use super::*;
use rustaxa_types::codec::rlp::final_chain::{LegacyBlockHeaderRlp, LegacyBlockHeaderRlpInput};

impl ConsensusQueryApi {
    pub(super) fn dashboard_execution_header(
        &self,
        period: u64,
        pbft: &Rlp<'_>,
    ) -> Result<Option<(H256, u64)>> {
        let repository = self.storage.final_chain();
        let Some(header) = repository.block_header_raw(period)? else {
            return Ok(None);
        };
        let Some(hash) = repository.block_hash_by_number(period)? else {
            return Ok(None);
        };
        let hash = h256_bytes(&hash)?;
        let Some(number) = repository.block_number_by_hash(hash)? else {
            return Ok(None);
        };
        anyhow::ensure!(
            decode_u64_le(&number, "DASHBOARD_EXECUTION_BLOCK_NUMBER")? == period,
            "DASHBOARD_EXECUTION_BLOCK_NUMBER_MISMATCH"
        );
        let final_chain = self
            .live_final_chain
            .as_ref()
            .context("DASHBOARD_FINAL_CHAIN_REQUIRED")?;
        let stored = StoredBlockHeaderRlp::new(&header);
        let materialized = LegacyBlockHeaderRlp::try_from(
            LegacyBlockHeaderRlpInput::new(
                stored,
                final_chain.block_gas_limit().as_u64(),
                final_chain.genesis_timestamp(),
            )
            .block_number(period.into())
            .signed_pbft_block(SignedPbftBlockRlp::new(pbft.as_raw())),
        )?;
        anyhow::ensure!(
            materialized.hash()? == hash,
            "DASHBOARD_EXECUTION_HEADER_HASH_MISMATCH"
        );
        let header = StoredFinalChainBlockHeader::try_from(stored)?;
        Ok(Some((hash, header.gas_used.as_u64())))
    }

    /// Returns a finalized FinalChain block view by block number.
    ///
    /// The query reads only Rust-owned FinalChain and period storage rows. It
    /// does not materialize C++ `BlockHeader`/`PbftBlock` objects and it does
    /// not expand transactions or receipts. Callers that need legacy encodings
    /// can use `stored_header_rlp` while migrating to the typed fields.
    pub fn final_chain_block_by_number(&self, number: u64) -> Result<FinalChainBlockView> {
        let Some(stored_header_rlp) = self.storage.final_chain().block_header_raw(number)? else {
            return Ok(FinalChainBlockView::default());
        };
        let Some(hash_bytes) = self.storage.final_chain().block_hash_by_number(number)? else {
            return Ok(FinalChainBlockView::default());
        };
        let block_hash = h256_bytes(&hash_bytes).context("CONSENSUS_QUERY_FINAL_CHAIN_HASH")?;
        let stored_header =
            StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&stored_header_rlp))
                .context("CONSENSUS_QUERY_FINAL_CHAIN_HEADER")?;
        let pbft_hash = self.pbft_block_hash_by_period(number)?;
        let header_rlp = match &self.live_final_chain {
            Some(final_chain) => final_chain.block_header(number.into())?.unwrap_or_default(),
            None => Vec::new(),
        };

        Ok(FinalChainBlockView {
            found: true,
            number,
            hash: block_hash.into(),
            parent_hash: stored_header.parent_hash.into(),
            author: H160::zero().into(),
            state_root: stored_header.state_root.into(),
            transactions_root: stored_header.transactions_root.into(),
            receipts_root: stored_header.receipts_root.into(),
            log_bloom: stored_header.log_bloom.as_ref().to_vec(),
            gas_used: stored_header.gas_used.as_u64(),
            total_reward: stored_header.total_reward.to_fixed_be_bytes(),
            header_rlp,
            stored_header_rlp,
            has_pbft_hash: pbft_hash.found,
            pbft_block_hash: pbft_hash.hash,
        })
    }

    /// Returns the finalized FinalChain block number for `block_hash`.
    ///
    /// The lookup reads the Rust-owned hash-to-number index directly. Missing
    /// hashes return `found == false`; malformed number bytes are errors so
    /// public adapters surface storage inconsistency instead of falling back to
    /// `FinalChain` in Rust mode.
    pub fn final_chain_block_number_by_hash(
        &self,
        block_hash: [u8; 32],
    ) -> Result<QueryNumberLookup> {
        let Some(number_bytes) = self
            .storage
            .final_chain()
            .block_number_by_hash(H256::from(block_hash))?
        else {
            return Ok(QueryNumberLookup::default());
        };
        Ok(QueryNumberLookup {
            found: true,
            value: decode_u64_le(&number_bytes, "CONSENSUS_QUERY_FINAL_CHAIN_BLOCK_NUMBER")?,
        })
    }

    /// Returns the latest finalized FinalChain block number.
    ///
    /// The value is read directly from Rust-owned FinalChain metadata. Missing
    /// metadata returns zero, matching the Rust FinalChain runtime and legacy
    /// genesis behavior.
    pub fn final_chain_last_block_number(&self) -> Result<u64> {
        let Some(raw) = self
            .storage
            .final_chain()
            .meta_value(FINAL_CHAIN_META_LAST_NUMBER)?
        else {
            return Ok(0);
        };
        decode_u64_le(&raw, "CONSENSUS_QUERY_FINAL_CHAIN_LAST_NUMBER")
    }

    /// Returns one validator's eligible DPoS vote count at an exact finalized block.
    pub fn final_chain_dpos_eligible_vote_count(
        &self,
        block_number: u64,
        address: [u8; 20],
    ) -> Result<u64> {
        self.live_final_chain
            .as_ref()
            .context("CONSENSUS_QUERY_LIVE_FINAL_CHAIN_UNAVAILABLE")?
            .dpos_eligible_vote_count(block_number.into(), address)
    }

    /// Returns the total eligible DPoS vote count at an exact finalized block.
    pub fn final_chain_dpos_eligible_total_vote_count(&self, block_number: u64) -> Result<u64> {
        self.live_final_chain
            .as_ref()
            .context("CONSENSUS_QUERY_LIVE_FINAL_CHAIN_UNAVAILABLE")?
            .dpos_eligible_total_vote_count(block_number.into())
    }

    /// Returns validator stakes in canonical address order.
    pub fn final_chain_dpos_validators_total_stakes(
        &self,
        block_number: u64,
    ) -> Result<Vec<DposValidatorStake>> {
        self.live_final_chain
            .as_ref()
            .context("CONSENSUS_QUERY_LIVE_FINAL_CHAIN_UNAVAILABLE")?
            .dpos_validators_total_stakes(block_number.into())
    }

    /// Returns the total delegated amount as canonical unsigned big-endian bytes.
    pub fn final_chain_dpos_total_amount_delegated(&self, block_number: u64) -> Result<Vec<u8>> {
        self.live_final_chain
            .as_ref()
            .context("CONSENSUS_QUERY_LIVE_FINAL_CHAIN_UNAVAILABLE")?
            .dpos_total_amount_delegated(block_number.into())
    }

    /// Returns the native DPoS yield active at the requested finalized block.
    pub fn final_chain_dpos_yield(&self, block_number: u64) -> Result<u64> {
        self.live_final_chain
            .as_ref()
            .context("CONSENSUS_QUERY_LIVE_FINAL_CHAIN_UNAVAILABLE")?
            .dpos_yield(block_number.into())
    }

    /// Returns total supply as canonical unsigned big-endian bytes.
    pub fn final_chain_dpos_total_supply(&self, block_number: u64) -> Result<Vec<u8>> {
        self.live_final_chain
            .as_ref()
            .context("CONSENSUS_QUERY_LIVE_FINAL_CHAIN_UNAVAILABLE")?
            .dpos_total_supply(block_number.into())
    }

    /// Executes the deterministic native DPoS/slashing read-only call path.
    ///
    /// Arbitrary EVM calls remain a concrete StateAPI leaf. Keeping native
    /// precompile semantics on this live query client prevents the physical
    /// executor from becoming an alternate consensus implementation.
    pub fn final_chain_native_call(
        &self,
        request: crate::FinalChainCallRequest,
    ) -> Result<rustaxa_types::FinalChainCallOutcome> {
        self.live_final_chain
            .as_ref()
            .context("CONSENSUS_QUERY_LIVE_FINAL_CHAIN_UNAVAILABLE")?
            .call(request)
    }

    /// Returns finalized block numbers whose indexed bloom contains `bloom`.
    ///
    /// The query follows the Rust FinalChain bloom-index traversal but keeps the
    /// public facade storage-only: missing and empty chunks decode as zero chunks,
    /// malformed chunks are errors, and the range is inclusive.
    pub fn final_chain_blocks_with_bloom(
        &self,
        bloom: [u8; 256],
        from: u64,
        to: u64,
    ) -> Result<Vec<u64>> {
        if from > to {
            return Ok(Vec::new());
        }

        let root_level = FINAL_CHAIN_BLOOM_INDEX_LEVELS - 1;
        let root_units = final_chain_bloom_index_units(FINAL_CHAIN_BLOOM_INDEX_LEVELS)?;
        let first_index = from / root_units;
        let last_index = to / root_units + u64::from(!to.is_multiple_of(root_units));
        let mut result = Vec::new();
        for index in first_index..=last_index {
            self.final_chain_blocks_with_bloom_at(
                &bloom.into(),
                from,
                to,
                root_level,
                index,
                &mut result,
            )?;
        }
        Ok(result)
    }

    fn final_chain_blocks_with_bloom_at(
        &self,
        bloom: &FinalChainLogBloom,
        from: u64,
        to: u64,
        level: u64,
        index: u64,
        result: &mut Vec<u64>,
    ) -> Result<()> {
        let course_units = final_chain_bloom_index_units(level + 1)?;
        let fine_units = final_chain_bloom_index_units(level)?;
        let range_start = index
            .checked_mul(course_units)
            .ok_or_else(|| anyhow::anyhow!("CONSENSUS_QUERY_BLOOM_RANGE_OVERFLOW"))?;
        let range_end = index
            .checked_add(1)
            .and_then(|value| value.checked_mul(course_units))
            .and_then(|value| value.checked_sub(1))
            .ok_or_else(|| anyhow::anyhow!("CONSENSUS_QUERY_BLOOM_RANGE_OVERFLOW"))?;
        if range_end < from || range_start > to {
            return Ok(());
        }

        let offset_begin = if from > range_start {
            (from - range_start) / fine_units
        } else {
            0
        };
        let offset_end = if to < range_end {
            (to - range_start) / fine_units + 1
        } else {
            FINAL_CHAIN_BLOOM_INDEX_SIZE as u64
        };
        let chunk_id = final_chain_log_bloom_chunk_id(level, index)
            .context("CONSENSUS_QUERY_BLOOM_CHUNK_ID")?;
        let raw = self.storage.final_chain().log_blooms_chunk_raw(chunk_id)?;
        let chunk = decode_final_chain_log_bloom_chunk(raw.as_deref())
            .context("CONSENSUS_QUERY_BLOOM_CHUNK")?;
        for offset in offset_begin..offset_end {
            let slot = usize::try_from(offset).context("CONSENSUS_QUERY_BLOOM_SLOT")?;
            if !log_bloom_contains(&chunk[slot], bloom) {
                continue;
            }
            let child_index = offset
                .checked_add(
                    index
                        .checked_mul(FINAL_CHAIN_BLOOM_INDEX_SIZE as u64)
                        .ok_or_else(|| {
                            anyhow::anyhow!("CONSENSUS_QUERY_BLOOM_CHILD_INDEX_OVERFLOW")
                        })?,
                )
                .ok_or_else(|| anyhow::anyhow!("CONSENSUS_QUERY_BLOOM_CHILD_INDEX_OVERFLOW"))?;
            if level > 0 {
                self.final_chain_blocks_with_bloom_at(
                    bloom,
                    from,
                    to,
                    level - 1,
                    child_index,
                    result,
                )?;
            } else if child_index >= from && child_index <= to {
                result.push(child_index);
            }
        }
        Ok(())
    }
}

fn final_chain_bloom_index_units(level_count: u64) -> Result<u64> {
    let mut units = 1u64;
    for _ in 0..level_count {
        units = units
            .checked_mul(FINAL_CHAIN_BLOOM_INDEX_SIZE as u64)
            .ok_or_else(|| anyhow::anyhow!("CONSENSUS_QUERY_BLOOM_INDEX_UNIT_OVERFLOW"))?;
    }
    Ok(units)
}

fn log_bloom_contains(stored: &FinalChainLogBloom, query: &FinalChainLogBloom) -> bool {
    stored
        .as_ref()
        .iter()
        .zip(query.as_ref())
        .all(|(stored, query)| stored & query == *query)
}
