//! Reads the bounded historical redelegation source and destination nodes.

use super::*;

impl FinalChain {
    /// Captures the earlier-loaded Go source node for one bounded full removal.
    ///
    /// Inputs are the original snapshot, caller/endpoints/principal and invocation
    /// block. Returns the exact count2, zero-index current node only for a complete
    /// two-member, post-fix/pre-Aspen2 retained-validator profile, with source
    /// first or last. The retained member is selected by source identity.
    /// Head/cursor/mirror and absent destination authority must match. Nonmatching
    /// shapes return None without mutation; required graph/ledger integrity errors
    /// propagate. The shared staged guard and kernel use this same eligibility.
    pub(super) fn bounded_redelegate_loaded_source_node(
        &self,
        snapshot: &DposSnapshot,
        delegator: [u8; 20],
        from: [u8; 20],
        to: [u8; 20],
        amount: U256,
        block_number: FinalChainBlockNumber,
    ) -> Result<Option<(NodeKey, Node)>, anyhow::Error> {
        let source = snapshot
            .delegations
            .get(&from)
            .and_then(|rows| rows.get(&delegator));
        let members = snapshot
            .delegator_validators
            .get(&delegator)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let [first, second] = members else {
            return Ok(None);
        };
        let retained = if *first == from {
            second
        } else if *second == from {
            first
        } else {
            return Ok(None);
        };
        if *retained == from
            || *retained == to
            || from == to
            || amount.is_zero()
            || source.is_none_or(|row| row.as_u256() != amount)
            || snapshot
                .delegations
                .get(&to)
                .is_some_and(|rows| rows.contains_key(&delegator))
            || snapshot
                .delegations
                .get(retained)
                .and_then(|rows| rows.get(&delegator))
                .is_none_or(StoredDposTokenAmount::is_zero)
            || snapshot
                .delegations
                .values()
                .filter(|rows| rows.contains_key(&delegator))
                .count()
                != 2
            || snapshot
                .total_stakes
                .get(&from)
                .is_none_or(|row| row.as_u256() <= amount)
            || snapshot
                .total_stakes
                .get(&to)
                .is_none_or(StoredDposTokenAmount::is_zero)
            || snapshot
                .total_stakes
                .get(retained)
                .is_none_or(StoredDposTokenAmount::is_zero)
            || block_number <= self.rewards_config.fix_redelegate_block_num
            || !self.magnolia_active(block_number)
            || !self.ficus_active_at(block_number)
            || self.aspen_part_two_active(block_number)
        {
            return Ok(None);
        }
        if !snapshot.delegation_ledger_history_complete
            || !snapshot.redelegate_same_validator_history_complete
        {
            anyhow::bail!(
                "bounded source-current redelegation requires complete principal history"
            );
        }
        if [from, to, *retained].iter().any(|validator| {
            snapshot
                .redelegate_same_validator_corruption
                .contains(validator)
        }) {
            return Ok(None);
        }
        validate_dpos_principal_ledger(snapshot)?;
        let graph = &snapshot.reward_reference_graph;
        let current = graph.current_block()?;
        if current != block_number.as_u64() {
            return Ok(None);
        }
        let key = NodeKey {
            validator: from,
            block: current,
        };
        let loaded = match graph.load_node(&key) {
            Ok(node) => node,
            Err(DposRewardGraphError::MissingNode { validator, block })
                if validator == from && block == current =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        let zero = DposRewardIndex::zero();
        if loaded.count != 2
            || loaded.reward_per_stake != zero
            || graph.read_validator_head(&from)? != current
            || graph.read_cursor(&from, &delegator)? != current
            || graph.is_stale_head(&from)?
            || graph.is_stale_head(&to)?
            || snapshot
                .delegation_reward_cursors
                .get(&from)
                .and_then(|rows| rows.get(&delegator))
                .is_none_or(|row| row.index != zero)
            || snapshot
                .validator_reward_per_stake
                .get(&from)
                .is_none_or(|row| row.index != zero)
            || snapshot
                .validator_reward_per_stake
                .get(&to)
                .is_some_and(|row| row.index != zero)
            || snapshot
                .delegation_reward_cursors
                .get(&to)
                .is_some_and(|rows| rows.contains_key(&delegator))
            || [from, to].iter().any(|validator| {
                snapshot
                    .delegator_rewards
                    .get(validator)
                    .is_some_and(|row| !row.is_zero())
                    || snapshot
                        .commission_rewards
                        .get(validator)
                        .is_some_and(|row| !row.is_zero())
            })
        {
            return Ok(None);
        }
        let destination_head = graph.read_validator_head(&to)?;
        if destination_head >= current {
            return Ok(None);
        }
        let destination_node = graph.load_node(&NodeKey {
            validator: to,
            block: destination_head,
        })?;
        if destination_node.count != 2 || destination_node.reward_per_stake != zero {
            return Ok(None);
        }
        match graph.load_node(&NodeKey {
            validator: to,
            block: current,
        }) {
            Err(DposRewardGraphError::MissingNode { validator, block })
                if validator == to && block == current => {}
            Ok(_) => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        match graph.read_cursor(&to, &delegator) {
            Err(DposRewardGraphError::MissingCursor {
                validator,
                delegator: owner,
            }) if validator == to && owner == delegator => {}
            Ok(_) => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        Ok(Some((key, loaded)))
    }

    /// Captures the earlier-loaded source for bounded full/existing redelegation.
    ///
    /// Requires two positive pairs ordered [source, destination], retained source
    /// stake, complete histories and ledger, post-fix Magnolia/Ficus/pre-Aspen2,
    /// and BOTH current nodes count2/index0 with exact head/cursor/zero mirrors
    /// and pools. Returns the source copy without mutation, None for unsupported
    /// shapes, and propagates required graph or ledger integrity errors. The
    /// staged boundary and kernel share this eligibility; destination already
    /// preserves its independently loaded count through write_cursor.
    pub(super) fn bounded_existing_destination_loaded_source_node(
        &self,
        snapshot: &DposSnapshot,
        delegator: [u8; 20],
        from: [u8; 20],
        to: [u8; 20],
        amount: U256,
        block_number: FinalChainBlockNumber,
    ) -> Result<Option<(NodeKey, Node)>, anyhow::Error> {
        if from == to
            || amount.is_zero()
            || snapshot
                .delegator_validators
                .get(&delegator)
                .map(Vec::as_slice)
                != Some([from, to].as_slice())
            || snapshot
                .delegations
                .get(&from)
                .and_then(|rows| rows.get(&delegator))
                .is_none_or(|row| row.as_u256() != amount)
            || snapshot
                .delegations
                .get(&to)
                .and_then(|rows| rows.get(&delegator))
                .is_none_or(StoredDposTokenAmount::is_zero)
            || snapshot
                .delegations
                .values()
                .filter(|rows| rows.contains_key(&delegator))
                .count()
                != 2
            || snapshot
                .total_stakes
                .get(&from)
                .is_none_or(|row| row.as_u256() <= amount)
            || snapshot
                .total_stakes
                .get(&to)
                .is_none_or(StoredDposTokenAmount::is_zero)
            || block_number <= self.rewards_config.fix_redelegate_block_num
            || !self.magnolia_active(block_number)
            || !self.ficus_active_at(block_number)
            || self.aspen_part_two_active(block_number)
        {
            return Ok(None);
        }
        if !snapshot.delegation_ledger_history_complete
            || !snapshot.redelegate_same_validator_history_complete
        {
            anyhow::bail!("bounded full/existing redelegation requires complete principal history");
        }
        if [from, to].iter().any(|validator| {
            snapshot
                .redelegate_same_validator_corruption
                .contains(validator)
        }) {
            return Ok(None);
        }
        validate_dpos_principal_ledger(snapshot)?;
        let graph = &snapshot.reward_reference_graph;
        let current = graph.current_block()?;
        if current != block_number.as_u64() {
            return Ok(None);
        }
        let zero = DposRewardIndex::zero();
        let mut source = None;
        for validator in [from, to] {
            let key = NodeKey {
                validator,
                block: current,
            };
            let loaded = match graph.load_node(&key) {
                Ok(node) => node,
                Err(DposRewardGraphError::MissingNode {
                    validator: missing,
                    block,
                }) if missing == validator && block == current => return Ok(None),
                Err(error) => return Err(error.into()),
            };
            if loaded.count != 2
                || loaded.reward_per_stake != zero
                || graph.read_validator_head(&validator)? != current
                || graph.read_cursor(&validator, &delegator)? != current
                || graph.is_stale_head(&validator)?
                || snapshot
                    .delegation_reward_cursors
                    .get(&validator)
                    .and_then(|rows| rows.get(&delegator))
                    .is_none_or(|row| row.index != zero)
                || snapshot
                    .validator_reward_per_stake
                    .get(&validator)
                    .is_none_or(|row| row.index != zero)
                || snapshot
                    .delegator_rewards
                    .get(&validator)
                    .is_some_and(|row| !row.is_zero())
                || snapshot
                    .commission_rewards
                    .get(&validator)
                    .is_some_and(|row| !row.is_zero())
            {
                return Ok(None);
            }
            if validator == from {
                source = Some((key, loaded));
            }
        }
        Ok(source)
    }
}
