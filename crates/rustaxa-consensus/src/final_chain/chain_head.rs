//! Reads finalized head, block header, hash, and bloom indexes.

use super::*;

impl FinalChain {
    /// Prunes native block lookup indexes below the retained block number.
    /// Missing history is a no-op and storage errors propagate without
    /// changing in-memory FinalChain state.
    pub fn prune_block_indexes_before(&self, first_to_keep: u64) -> Result<u64> {
        self.storage
            .final_chain()
            .prune_block_indexes_before(first_to_keep)
    }

    pub fn last_block_number(&self) -> Result<u64, anyhow::Error> {
        Ok(self.last_block_number_typed()?.as_u64())
    }

    /// Returns the immutable DPoS delegation delay configured for this chain.
    ///
    /// The value is expressed in finalized block heights and requires no storage read.
    pub(crate) fn dpos_delegation_delay(&self) -> u64 {
        self.dpos_delegation_delay
    }

    /// Returns the latest finalized block as a typed lifecycle identity.
    pub fn last_block_number_typed(&self) -> Result<FinalChainBlockNumber, anyhow::Error> {
        let Some(raw) = self
            .storage
            .final_chain()
            .meta_value(Self::DB_META_LAST_NUMBER)?
        else {
            return Ok(FinalChainBlockNumber::GENESIS);
        };
        Ok(FinalChainBlockNumber::new(decode_u64_le(
            &raw,
            "final_chain_meta/LAST_NUMBER",
        )?))
    }

    /// Returns the exact descriptor that an external state-db must precede
    /// before it may stage the next FinalChain block.
    pub(crate) fn committed_state_descriptor(
        &self,
    ) -> Result<FinalChainExternalEvmCommittedStateDescriptor, anyhow::Error> {
        let period = self.last_block_number_typed()?;
        let raw_header = self
            .storage
            .final_chain()
            .block_header_raw(period.as_u64())?
            .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_COMMITTED_HEADER_MISSING"))?;
        let header = StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&raw_header))?;
        Ok(FinalChainExternalEvmCommittedStateDescriptor {
            period,
            state_root: header.state_root.into(),
        })
    }

    pub fn block_number(&self, hash: [u8; 32]) -> Result<Option<u64>, anyhow::Error> {
        Ok(self.block_number_typed(hash)?.map(Into::into))
    }

    /// Looks up a finalized block identity without erasing its domain type.
    pub fn block_number_typed(
        &self,
        hash: [u8; 32],
    ) -> Result<Option<FinalChainBlockNumber>, anyhow::Error> {
        let Some(raw) = self
            .storage
            .final_chain()
            .block_number_by_hash(ethereum_types::H256::from(hash))?
        else {
            return Ok(None);
        };
        Ok(Some(FinalChainBlockNumber::new(decode_u64_le(
            &raw,
            "final_chain_blk_number_by_hash",
        )?)))
    }

    pub fn block_hash(&self, num: FinalChainBlockNumber) -> Result<Option<Vec<u8>>, anyhow::Error> {
        self.storage
            .final_chain()
            .block_hash_by_number(num.as_u64())
    }

    /// Returns the FinalChain hash that a PBFT block for `period` must carry.
    ///
    /// Periods through the delegation delay commit to zero. Later periods
    /// commit to the delayed state root before Cornus and to the delayed
    /// block hash from the Cornus activation period. Existing databases that
    /// finalized the first delayed commitment with the legacy Rust rule keep
    /// using block hashes, as proven by their local finalized history.
    pub fn pbft_final_chain_hash(&self, period: u64) -> Result<Option<[u8; 32]>, anyhow::Error> {
        if period <= self.dpos_delegation_delay {
            return Ok(Some([0; 32]));
        }

        let lookup_block = period - self.dpos_delegation_delay;
        if !self.is_on_cornus(period.into()) && self.local_delayed_commitment_rule()? != Some(true)
        {
            return self.delayed_state_root(lookup_block);
        }
        self.delayed_block_hash(lookup_block)
    }

    /// Checks the legacy hash at the first pre-Cornus commitment in synced history.
    /// The caller must still verify the certificate and commit the exact block.
    pub(crate) fn matches_first_legacy_sync_commitment(
        &self,
        period: u64,
        candidate: [u8; 32],
    ) -> Result<bool> {
        Ok(self.dpos_delegation_delay.checked_add(1) == Some(period)
            && !self.is_on_cornus(period.into())
            && self.last_block_number()? == self.dpos_delegation_delay
            && self.delayed_block_hash(1)? == Some(candidate))
    }

    fn local_delayed_commitment_rule(&self) -> Result<Option<bool>> {
        let Some(first) = self.dpos_delegation_delay.checked_add(1) else {
            return Ok(None);
        };
        let head = self.last_block_number()?;
        if head < first || self.is_on_cornus(first.into()) {
            return Ok(None);
        }
        let first_rule = self.recorded_delayed_commitment_rule(first)?;
        if first_rule.is_some() || head == first || self.is_on_cornus(head.into()) {
            return Ok(first_rule);
        }
        self.recorded_delayed_commitment_rule(head)
    }

    fn recorded_delayed_commitment_rule(&self, period: u64) -> Result<Option<bool>> {
        use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
        use rustaxa_types::pbft::PbftBlockLink;

        let period_data = self.storage.period().data_raw(period)?;
        if period_data.is_empty() {
            return Ok(None);
        }
        let block = Rlp::new(&period_data).at(0)?;
        let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(block.as_raw()))?;
        ensure!(
            link.period == period
                && self.storage.period().by_pbft_hash(link.block_hash)? == Some(period),
            "PBFT_DELAYED_COMMITMENT_HISTORY_MISMATCH"
        );
        let recorded: H256 = block.val_at(3)?;
        let delayed = period - self.dpos_delegation_delay;
        let state_root = self.delayed_state_root(delayed)?;
        let block_hash = self.delayed_block_hash(delayed)?;
        Ok(match (state_root, block_hash) {
            (Some(root), Some(hash)) if root != hash && recorded.0 == hash => Some(true),
            (Some(root), Some(hash)) if root != hash && recorded.0 == root => Some(false),
            _ => None,
        })
    }

    fn delayed_state_root(&self, block: u64) -> Result<Option<[u8; 32]>> {
        let Some(raw) = self.storage.final_chain().block_header_raw(block)? else {
            return Ok(None);
        };
        let header = StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&raw))?;
        Ok(Some(header.state_root.into()))
    }

    fn delayed_block_hash(&self, lookup_block: u64) -> Result<Option<[u8; 32]>> {
        let Some(hash) = self.block_hash(lookup_block.into())? else {
            return Ok(None);
        };
        anyhow::ensure!(
            hash.len() == 32,
            "final_chain_blk_hash_by_number/{lookup_block} has invalid hash length: expected 32, got {}",
            hash.len()
        );
        let mut out = [0u8; 32];
        out.copy_from_slice(&hash);
        Ok(Some(out))
    }

    /// Returns finalized block numbers whose indexed bloom contains `bloom`.
    ///
    /// Inputs are the query bloom and inclusive block-number range. The lookup
    /// follows the legacy two-level FinalChain bloom index exactly: missing
    /// chunks decode as zero chunks, malformed persisted chunks are errors, and
    /// a stored bloom matches when every bit in the query bloom is present.
    pub fn with_block_bloom(
        &self,
        bloom: &FinalChainLogBloom,
        from: FinalChainBlockNumber,
        to: FinalChainBlockNumber,
    ) -> Result<Vec<FinalChainBlockNumber>, anyhow::Error> {
        let from = from.as_u64();
        let to = to.as_u64();
        if from > to {
            return Ok(Vec::new());
        }

        let root_level = FINAL_CHAIN_BLOOM_INDEX_LEVELS - 1;
        let root_units = final_chain_bloom_index_units(FINAL_CHAIN_BLOOM_INDEX_LEVELS)?;
        let first_index = from / root_units;
        let last_index = to / root_units + u64::from(!to.is_multiple_of(root_units));
        let mut result = Vec::new();
        for index in first_index..=last_index {
            self.with_block_bloom_at(bloom, from, to, root_level, index, &mut result)?;
        }
        Ok(result)
    }

    pub(super) fn with_block_bloom_at(
        &self,
        bloom: &FinalChainLogBloom,
        from: u64,
        to: u64,
        level: u64,
        index: u64,
        result: &mut Vec<FinalChainBlockNumber>,
    ) -> Result<(), anyhow::Error> {
        let course_units = final_chain_bloom_index_units(level + 1)?;
        let fine_units = final_chain_bloom_index_units(level)?;
        let range_start = index
            .checked_mul(course_units)
            .ok_or_else(|| anyhow::anyhow!("final-chain bloom query range overflow"))?;
        let range_end = index
            .checked_add(1)
            .and_then(|value| value.checked_mul(course_units))
            .and_then(|value| value.checked_sub(1))
            .ok_or_else(|| anyhow::anyhow!("final-chain bloom query range overflow"))?;

        if range_start > to || range_end < from {
            return Ok(());
        }

        let offset_begin = if from > range_start {
            (from - range_start) / fine_units
        } else {
            0
        };
        let offset_end = if to < range_end {
            (to - range_start) / fine_units
        } else {
            FINAL_CHAIN_BLOOM_INDEX_SIZE as u64 - 1
        };
        let chunk_id = final_chain_log_bloom_chunk_id(level, index)?;
        let raw = self.storage.final_chain().log_blooms_chunk_raw(chunk_id)?;
        let chunk = decode_final_chain_log_bloom_chunk(raw.as_deref())?;

        for offset in offset_begin..=offset_end {
            let slot = offset as usize;
            if !log_bloom_contains(&chunk[slot], bloom) {
                continue;
            }
            let child_index = index
                .checked_mul(FINAL_CHAIN_BLOOM_INDEX_SIZE as u64)
                .and_then(|value| value.checked_add(offset))
                .ok_or_else(|| anyhow::anyhow!("final-chain bloom child index overflow"))?;
            if level == 0 {
                result.push(FinalChainBlockNumber::new(child_index));
            } else {
                self.with_block_bloom_at(bloom, from, to, level - 1, child_index, result)?;
            }
        }
        Ok(())
    }

    pub fn block_header(
        &self,
        num: FinalChainBlockNumber,
    ) -> Result<Option<Vec<u8>>, anyhow::Error> {
        let num_raw = num.as_u64();
        let Some(raw_header) = self.storage.final_chain().block_header_raw(num_raw)? else {
            return Ok(None);
        };
        let pbft_block = if num.is_genesis() {
            None
        } else {
            let period_data = self.storage.period().data_raw(num_raw)?;
            if period_data.is_empty() {
                return Ok(None);
            }
            let period_data_rlp = Rlp::new(&period_data);
            Some(
                period_data_rlp
                    .at(Self::PBFT_BLOCK_POS_IN_PERIOD_DATA)?
                    .as_raw()
                    .to_vec(),
            )
        };
        let mut header_input = LegacyBlockHeaderRlpInput::new(
            StoredBlockHeaderRlp::new(&raw_header),
            self.block_gas_limit.as_u64(),
            self.genesis_timestamp,
        )
        .block_number(num);
        if let Some(pbft_block) = pbft_block.as_deref() {
            header_input = header_input.signed_pbft_block(SignedPbftBlockRlp::new(pbft_block));
        }

        Ok(Some(
            LegacyBlockHeaderRlp::try_from(header_input)?.into_vec(),
        ))
    }

    /// Ensures the canonical PBFT period envelope needed to materialize public
    /// FinalChain headers is durable before external state execution begins.
    /// Existing bytes must match exactly so retries cannot rewrite consensus
    /// history.
    pub fn ensure_period_data(
        &self,
        period: FinalChainBlockNumber,
        period_data_rlp: &[u8],
    ) -> Result<(), anyhow::Error> {
        let existing = self.storage.period().data_raw(period.as_u64())?;
        if existing.is_empty() {
            self.storage
                .period()
                .write(period.as_u64(), period_data_rlp)?;
        } else if existing != period_data_rlp {
            anyhow::bail!("FINAL_CHAIN_PERIOD_DATA_MISMATCH");
        }
        Ok(())
    }

    pub fn transaction_location(&self, hash: [u8; 32]) -> Result<Option<Vec<u8>>, anyhow::Error> {
        self.storage
            .transaction()
            .location_rlp(ethereum_types::H256::from(hash))
    }

    pub fn transaction_count(&self, period: FinalChainBlockNumber) -> Result<u64, anyhow::Error> {
        let regular = self.storage.transaction().count(period.as_u64())?;
        let system_hashes = self
            .storage
            .transaction()
            .period_system_hashes_rlp(period.as_u64())?;
        let system = if system_hashes.is_empty() {
            0
        } else {
            Rlp::new(&system_hashes).item_count()? as u64
        };
        regular
            .checked_add(system)
            .ok_or_else(|| anyhow::anyhow!("final-chain transaction count overflow"))
    }

    /// Returns the persisted FinalChain execution counters from Rust storage.
    ///
    /// These counters are absolute values published with finalized-block
    /// visibility. C++ shims may mirror them into temporary sidecar atomics for
    /// legacy public API compatibility, but consensus storage ownership remains
    /// in `rustaxa-storage`.
    pub fn execution_status(&self) -> Result<FinalChainExecutionStatus, anyhow::Error> {
        self.finalization_execution_status(0, 0)
    }
}
