//! Encodes delegation balances and undelegation pages from the selected snapshot.

use super::*;

impl FinalChain {
    pub(super) fn encode_dpos_total_delegation(
        &self,
        block_number: FinalChainBlockNumber,
        delegator: [u8; 20],
    ) -> Result<Vec<u8>, anyhow::Error> {
        let snapshot = self.dpos_snapshot_at_finalized_block(block_number)?;
        Self::encode_dpos_total_delegation_from_snapshot(&snapshot, delegator)
    }

    /// Encodes one delegator's total principal from the authoritative membership order.
    ///
    /// The legacy precompile walks the delegator-to-validator iterable map and
    /// loads exactly one principal row per member. Duplicate members, dangling
    /// rows, over-wide values, and a sum outside `uint256` are persisted-state
    /// corruption and therefore fail instead of being silently skipped.
    pub(super) fn encode_dpos_total_delegation_from_snapshot(
        snapshot: &DposSnapshot,
        delegator: [u8; 20],
    ) -> Result<Vec<u8>, anyhow::Error> {
        let membership = dpos_total_delegation_membership(snapshot, delegator)?;
        let total = membership
            .iter()
            .try_fold(U256::zero(), |total, validator| {
                let stake = snapshot
                    .delegations
                    .get(validator)
                    .and_then(|delegations| delegations.get(&delegator))
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "DPoS total delegation membership references a missing principal row"
                        )
                    })?;
                total
                    .checked_add(stake.as_u256())
                    .ok_or_else(|| anyhow::anyhow!("DPoS total delegation overflow"))
            })?;
        Ok(abi_word_from_u256_bytes(&u256_to_big_endian(total))?.to_vec())
    }

    pub(super) fn encode_dpos_delegations(
        &self,
        block_number: FinalChainBlockNumber,
        delegator: [u8; 20],
        batch: u32,
    ) -> Result<Vec<u8>, anyhow::Error> {
        let snapshot = self.dpos_snapshot_at_finalized_block(block_number)?;
        self.encode_dpos_delegations_from_snapshot(&snapshot, delegator, batch)
    }

    pub(super) fn encode_dpos_delegations_from_snapshot(
        &self,
        snapshot: &DposSnapshot,
        delegator: [u8; 20],
        batch: u32,
    ) -> Result<Vec<u8>, anyhow::Error> {
        // Graph provenance is part of the method's storage contract even when
        // the requested page is empty. Older snapshots cannot serve a partial
        // success merely because no reward row happens to be selected.
        snapshot.reward_reference_graph.current_block()?;
        let membership = dpos_total_delegation_membership(snapshot, delegator)?;
        let count = u32::try_from(membership.len())
            .map_err(|_| anyhow::anyhow!("getDelegations count exceeds uint32"))?;
        let start = batch.wrapping_mul(DPOS_GET_DELEGATIONS_MAX_COUNT as u32);
        let end_index = start.wrapping_add(DPOS_GET_DELEGATIONS_MAX_COUNT as u32);
        let page = membership
            .iter()
            .skip(start as usize)
            .take(DPOS_GET_DELEGATIONS_MAX_COUNT)
            .collect::<Vec<_>>();
        let is_end = start >= count || count <= end_index;
        let mut output = Vec::new();
        output.extend_from_slice(&abi_word_from_u64(64));
        output.extend_from_slice(&abi_word_from_bool(is_end));
        output.extend_from_slice(&abi_word_from_usize(page.len(), "getDelegations length")?);
        for validator in page {
            let stake = snapshot
                .delegations
                .get(validator)
                .and_then(|validator_delegations| validator_delegations.get(&delegator))
                .ok_or_else(|| {
                    anyhow::anyhow!("DPoS delegation membership references a missing principal row")
                })?;
            let total_stake = snapshot.total_stakes.get(validator).ok_or_else(|| {
                anyhow::anyhow!("DPoS delegation membership references a missing validator row")
            })?;
            let reward = if total_stake.is_zero() {
                U256::zero()
            } else {
                self.pending_delegator_reward(snapshot, *validator, delegator, stake.amount())?
            };
            output.extend_from_slice(&abi_word_from_address(*validator));
            output.extend_from_slice(&stake.amount().to_fixed_be_bytes());
            output.extend_from_slice(&abi_word_from_u256_bytes(&u256_to_big_endian(reward))?);
        }
        Ok(output)
    }

    pub(super) fn encode_dpos_undelegations(
        &self,
        block_number: FinalChainBlockNumber,
        delegator: [u8; 20],
        batch: u32,
    ) -> Result<Vec<u8>, anyhow::Error> {
        let snapshot = self.dpos_snapshot_at_finalized_block(block_number)?;
        self.encode_dpos_undelegations_from_snapshot(&snapshot, delegator, batch)
    }

    pub(super) fn encode_dpos_undelegations_from_snapshot(
        &self,
        snapshot: &DposSnapshot,
        delegator: [u8; 20],
        batch: u32,
    ) -> Result<Vec<u8>, anyhow::Error> {
        let flattened = dpos_undelegations_for_delegator(snapshot, delegator);
        validate_dpos_undelegations_page(&flattened)?;
        let count = u32::try_from(flattened.len())
            .map_err(|_| anyhow::anyhow!("getUndelegations count exceeds uint32"))?;
        let start = batch.wrapping_mul(DPOS_GET_UNDELEGATIONS_MAX_COUNT as u32);
        let end_index = start.wrapping_add(DPOS_GET_UNDELEGATIONS_MAX_COUNT as u32);
        let page = flattened
            .iter()
            .skip(start as usize)
            .take(DPOS_GET_UNDELEGATIONS_MAX_COUNT)
            .collect::<Vec<_>>();
        let is_end = start >= count || count <= end_index;

        let mut output = Vec::new();
        output.extend_from_slice(&abi_word_from_u64(64));
        output.extend_from_slice(&abi_word_from_bool(is_end));
        output.extend_from_slice(&abi_word_from_usize(page.len(), "getUndelegations length")?);
        for entry in page {
            encode_dpos_undelegation_payload(&mut output, snapshot, entry)?;
        }
        Ok(output)
    }

    pub(super) fn encode_dpos_undelegations_v2(
        &self,
        block_number: FinalChainBlockNumber,
        delegator: [u8; 20],
        batch: u32,
    ) -> Result<Vec<u8>, anyhow::Error> {
        let snapshot = self.dpos_snapshot_at_finalized_block(block_number)?;
        self.encode_dpos_undelegations_v2_from_snapshot(&snapshot, delegator, batch)
    }

    pub(super) fn encode_dpos_undelegations_v2_from_snapshot(
        &self,
        snapshot: &DposSnapshot,
        delegator: [u8; 20],
        batch: u32,
    ) -> Result<Vec<u8>, anyhow::Error> {
        validate_dpos_undelegations_v2_page(snapshot, delegator)?;
        let flattened = dpos_undelegations_v2_for_delegator(snapshot, delegator);
        let count = u32::try_from(flattened.len())
            .map_err(|_| anyhow::anyhow!("getUndelegationsV2 count exceeds uint32"))?;
        let start = batch.wrapping_mul(DPOS_GET_UNDELEGATIONS_MAX_COUNT as u32);
        let end_index = start.wrapping_add(DPOS_GET_UNDELEGATIONS_MAX_COUNT as u32);
        let page = flattened
            .iter()
            .skip(start as usize)
            .take(DPOS_GET_UNDELEGATIONS_MAX_COUNT)
            .copied()
            .collect::<Vec<_>>();
        let is_end = start >= count || count <= end_index;

        let mut output = Vec::new();
        output.extend_from_slice(&abi_word_from_u64(64));
        output.extend_from_slice(&abi_word_from_bool(is_end));
        output.extend_from_slice(&abi_word_from_usize(
            page.len(),
            "getUndelegationsV2 length",
        )?);
        for (validator, entry) in page {
            encode_dpos_undelegation_v2_payload(&mut output, snapshot, validator, entry)?;
        }
        Ok(output)
    }

    pub(super) fn encode_dpos_undelegation_v2(
        &self,
        block_number: FinalChainBlockNumber,
        delegator: [u8; 20],
        validator: [u8; 20],
        id: u64,
    ) -> Result<Option<Vec<u8>>, anyhow::Error> {
        let snapshot = self.dpos_snapshot_at_finalized_block(block_number)?;
        Self::encode_dpos_undelegation_v2_from_snapshot(&snapshot, delegator, validator, id)
    }

    pub(super) fn encode_dpos_undelegation_v2_from_snapshot(
        snapshot: &DposSnapshot,
        delegator: [u8; 20],
        validator: [u8; 20],
        id: u64,
    ) -> Result<Option<Vec<u8>>, anyhow::Error> {
        let Some(entry) = find_undelegation_v2(snapshot, delegator, validator, id) else {
            return Ok(None);
        };
        let mut output = Vec::new();
        encode_dpos_undelegation_v2_payload(&mut output, snapshot, validator, entry)?;
        Ok(Some(output))
    }
}
