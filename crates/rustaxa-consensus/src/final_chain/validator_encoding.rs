//! Encodes the native validator records and validator-page responses.

use super::*;

impl FinalChain {
    /// Encodes the DPoS `getValidator(address)` return value using C++ ABI parity.
    ///
    /// The returned struct contains dynamic string fields, so the ABI payload
    /// starts with an offset word followed by the tuple head and ABI string
    /// tails. Stake, commission reward, owner, commission, description, and
    /// endpoint are read from the exact finalized-block DPoS snapshot. DAG
    /// authorization queries intentionally apply the configured delegation
    /// delay before selecting a snapshot.
    pub(super) fn encode_dpos_validator(
        &self,
        block_number: FinalChainBlockNumber,
        validator: [u8; 20],
    ) -> Result<Option<Vec<u8>>, anyhow::Error> {
        let snapshot = self.dpos_snapshot_at_finalized_block(block_number)?;
        self.encode_dpos_validator_from_snapshot(&snapshot, block_number, validator)
    }

    pub(super) fn encode_dpos_validator_from_snapshot(
        &self,
        snapshot: &DposSnapshot,
        block_number: FinalChainBlockNumber,
        validator: [u8; 20],
    ) -> Result<Option<Vec<u8>>, anyhow::Error> {
        if !snapshot.total_stakes.contains_key(&validator) {
            if Self::dpos_validator_owned_rows_exist(snapshot, validator) {
                return Err(anyhow::anyhow!(
                    "DPoS validator snapshot inconsistency: orphan rows found without stake row"
                ));
            }
            return Ok(None);
        }
        let mut output = Vec::new();
        output.extend_from_slice(&abi_word_from_u64(32));
        output.extend_from_slice(&self.encode_dpos_validator_basic_info_payload(
            snapshot,
            validator,
            block_number,
        )?);
        Ok(Some(output))
    }

    /// Returns whether validator-owned rows remain without consulting canonical stake existence.
    ///
    /// Callers use this to distinguish an absent validator from a corrupt partially deleted
    /// validator. The canonical `total_stakes` row is intentionally excluded.
    pub(super) fn dpos_validator_owned_rows_exist(
        snapshot: &DposSnapshot,
        validator: [u8; 20],
    ) -> bool {
        snapshot.commission_rewards.contains_key(&validator)
            || snapshot.delegator_rewards.contains_key(&validator)
            || snapshot.validator_metadata.contains_key(&validator)
            || snapshot.vrf_keys.contains_key(&validator)
            || snapshot.vote_counts.contains_key(&validator)
            || snapshot.delegations.contains_key(&validator)
            || snapshot.validator_order.contains(&validator)
            || snapshot.delegation_reward_cursors.contains_key(&validator)
            || snapshot.validator_reward_per_stake.contains_key(&validator)
            || snapshot
                .redelegate_same_validator_corruption
                .contains(&validator)
    }

    pub(super) fn encode_dpos_validator_basic_info_payload(
        &self,
        snapshot: &DposSnapshot,
        validator: [u8; 20],
        block_number: FinalChainBlockNumber,
    ) -> Result<Vec<u8>, anyhow::Error> {
        let total_stake = snapshot
            .total_stakes
            .get(&validator)
            .map(StoredDposTokenAmount::to_snapshot_bytes)
            .ok_or_else(|| {
                anyhow::anyhow!("Rust FinalChain::call DPoS validator does not exist")
            })?;
        let commission_reward = snapshot
            .commission_rewards
            .get(&validator)
            .map(StoredDposTokenAmount::to_snapshot_bytes)
            .unwrap_or_default();
        let metadata = snapshot
            .validator_metadata
            .get(&validator)
            .cloned()
            .ok_or_else(|| {
                anyhow::anyhow!("Rust FinalChain::call DPoS validator metadata is missing")
            })?;
        let undelegations_count = if self.magnolia_active(block_number) {
            dpos_undelegations_count_for_validator(snapshot, validator)
        } else {
            0
        };
        Self::encode_validator_basic_info(
            &total_stake,
            &commission_reward,
            &metadata,
            undelegations_count,
        )
    }

    pub(super) fn encode_validator_basic_info(
        total_stake: &[u8],
        commission_reward: &[u8],
        metadata: &DposValidatorMetadata,
        undelegations_count: u16,
    ) -> Result<Vec<u8>> {
        let description_offset = 8usize
            .checked_mul(32)
            .ok_or_else(|| anyhow::anyhow!("validator ABI tuple head size overflow"))?;
        let endpoint_offset = description_offset
            .checked_add(abi_dynamic_bytes_tail_len(&metadata.description)?)
            .ok_or_else(|| anyhow::anyhow!("validator ABI endpoint offset overflow"))?;
        let description_tail_len = abi_dynamic_bytes_tail_len(&metadata.description)?;
        let endpoint_tail_len = abi_dynamic_bytes_tail_len(&metadata.endpoint)?;
        let output_capacity = 32usize
            .checked_add(description_offset)
            .and_then(|size| size.checked_add(description_tail_len))
            .and_then(|size| size.checked_add(endpoint_tail_len))
            .ok_or_else(|| anyhow::anyhow!("validator ABI output size overflow"))?;

        let mut output = Vec::with_capacity(output_capacity);
        output.extend_from_slice(&abi_word_from_u256_bytes(total_stake)?);
        output.extend_from_slice(&abi_word_from_u256_bytes(commission_reward)?);
        output.extend_from_slice(&abi_word_from_u64(u64::from(metadata.commission)));
        output.extend_from_slice(&abi_word_from_u64(metadata.last_commission_change));
        output.extend_from_slice(&abi_word_from_u64(u64::from(undelegations_count)));
        output.extend_from_slice(&abi_word_from_address(metadata.owner));
        output.extend_from_slice(&abi_word_from_usize(
            description_offset,
            "validator description offset",
        )?);
        output.extend_from_slice(&abi_word_from_usize(
            endpoint_offset,
            "validator endpoint offset",
        )?);
        output.extend_from_slice(&abi_bytes_tail(&metadata.description)?);
        output.extend_from_slice(&abi_bytes_tail(&metadata.endpoint)?);
        Ok(output)
    }

    pub(super) fn encode_dpos_validators(
        &self,
        block_number: FinalChainBlockNumber,
        batch: u32,
    ) -> Result<Vec<u8>, anyhow::Error> {
        let snapshot = self.dpos_snapshot_at_finalized_block(block_number)?;
        self.encode_dpos_validators_from_snapshot(&snapshot, batch, block_number)
    }

    pub(super) fn encode_dpos_validators_from_snapshot(
        &self,
        snapshot: &DposSnapshot,
        batch: u32,
        block_number: FinalChainBlockNumber,
    ) -> Result<Vec<u8>, anyhow::Error> {
        let page_size = DPOS_GET_VALIDATORS_MAX_COUNT as u32;
        let start = batch.wrapping_mul(page_size) as usize;
        let page = snapshot
            .validator_order
            .iter()
            .skip(start)
            .take(DPOS_GET_VALIDATORS_MAX_COUNT)
            .copied()
            .collect::<Vec<_>>();
        for validator in &page {
            self.validate_dpos_validator_page_entry(snapshot, *validator)?;
        }
        let is_end = start >= snapshot.validator_order.len()
            || snapshot.validator_order.len()
                <= usize::try_from((start as u32).wrapping_add(page_size))
                    .map_err(|_| anyhow::anyhow!("getValidators end offset does not fit usize"))?;
        self.encode_dpos_validator_page(snapshot, &page, is_end, block_number)
    }

    pub(super) fn encode_dpos_validators_for(
        &self,
        block_number: FinalChainBlockNumber,
        owner: [u8; 20],
        batch: u32,
    ) -> Result<Vec<u8>, anyhow::Error> {
        let snapshot = self.dpos_snapshot_at_finalized_block(block_number)?;
        self.encode_dpos_validators_for_from_snapshot(&snapshot, owner, batch, block_number)
    }

    pub(super) fn encode_dpos_validators_for_from_snapshot(
        &self,
        snapshot: &DposSnapshot,
        owner: [u8; 20],
        batch: u32,
        block_number: FinalChainBlockNumber,
    ) -> Result<Vec<u8>, anyhow::Error> {
        let to_skip = batch.wrapping_mul(DPOS_GET_VALIDATORS_MAX_COUNT as u32) as usize;
        let mut skipped = 0usize;
        let mut page = Vec::new();
        let mut is_end = true;
        for validator in &snapshot.validator_order {
            self.validate_dpos_validator_page_entry(snapshot, *validator)?;
            let metadata = snapshot.validator_metadata.get(validator).ok_or_else(|| {
                anyhow::anyhow!("Rust FinalChain::call DPoS validator metadata is missing")
            })?;
            if metadata.owner != owner {
                continue;
            }
            if skipped < to_skip {
                skipped += 1;
                continue;
            }
            if page.len() == DPOS_GET_VALIDATORS_MAX_COUNT {
                is_end = false;
                break;
            }
            page.push(*validator);
        }
        self.encode_dpos_validator_page(snapshot, &page, is_end, block_number)
    }

    pub(super) fn validate_dpos_validator_page_entry(
        &self,
        snapshot: &DposSnapshot,
        validator: [u8; 20],
    ) -> Result<(), anyhow::Error> {
        anyhow::ensure!(
            snapshot.total_stakes.contains_key(&validator),
            "Rust FinalChain::call DPoS validator order contains a missing validator"
        );
        anyhow::ensure!(
            snapshot.validator_metadata.contains_key(&validator),
            "Rust FinalChain::call DPoS validator order contains missing metadata"
        );
        Ok(())
    }

    pub(super) fn encode_dpos_validator_page(
        &self,
        snapshot: &DposSnapshot,
        validators: &[[u8; 20]],
        is_end: bool,
        block_number: FinalChainBlockNumber,
    ) -> Result<Vec<u8>, anyhow::Error> {
        let payloads = validators
            .iter()
            .map(|validator| {
                self.encode_dpos_validator_data_payload(snapshot, *validator, block_number)
            })
            .collect::<Result<Vec<_>>>()?;
        Self::encode_validator_payloads(payloads, is_end)
    }

    pub(super) fn encode_validator_payloads(
        payloads: Vec<Vec<u8>>,
        is_end: bool,
    ) -> Result<Vec<u8>> {
        let offsets_len = payloads
            .len()
            .checked_mul(32)
            .ok_or_else(|| anyhow::anyhow!("validator page offsets size overflow"))?;
        let mut array_tail = Vec::new();
        array_tail.extend_from_slice(&abi_word_from_usize(
            payloads.len(),
            "validator page length",
        )?);
        // ABI offsets inside a dynamic array of dynamic tuples are relative to
        // the element-head start immediately after the array length word.
        let mut next_offset = offsets_len;
        for payload in &payloads {
            array_tail.extend_from_slice(&abi_word_from_usize(
                next_offset,
                "validator page element offset",
            )?);
            next_offset = next_offset
                .checked_add(payload.len())
                .ok_or_else(|| anyhow::anyhow!("validator page element offset overflow"))?;
        }
        for payload in payloads {
            array_tail.extend_from_slice(&payload);
        }

        let mut output = Vec::new();
        output.extend_from_slice(&abi_word_from_u64(64));
        output.extend_from_slice(&abi_word_from_bool(is_end));
        output.extend_from_slice(&array_tail);
        Ok(output)
    }

    pub(super) fn encode_dpos_validator_data_payload(
        &self,
        snapshot: &DposSnapshot,
        validator: [u8; 20],
        block_number: FinalChainBlockNumber,
    ) -> Result<Vec<u8>, anyhow::Error> {
        let info_payload =
            self.encode_dpos_validator_basic_info_payload(snapshot, validator, block_number)?;
        let mut output = Vec::new();
        output.extend_from_slice(&abi_word_from_address(validator));
        output.extend_from_slice(&abi_word_from_u64(64));
        output.extend_from_slice(&info_payload);
        Ok(output)
    }
}
