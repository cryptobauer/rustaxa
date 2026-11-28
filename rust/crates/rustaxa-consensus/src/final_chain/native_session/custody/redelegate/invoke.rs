//! Execute authenticated redelegation and serialize its ordered writes.

use super::*;

impl FinalChainNativeSession<'_> {
    /// Authenticates, executes and serializes one prepared redelegation.
    pub(in crate::final_chain::native_session::custody) fn invoke_redelegate(
        &mut self,
        transaction: DposTransaction,
        quote: FinalChainNativeGasQuote,
        state: &dyn FinalChainNativeStateRead,
    ) -> Result<FinalChainNativeInvocationResult, FinalChainNativeSessionError> {
        let DposTransaction::Redelegate {
            delegator,
            from,
            to,
            amount,
        } = transaction
        else {
            return Err(FinalChainNativeSessionError::UnsupportedOperation);
        };
        let before = &self.dpos_state;
        let amount_value = u256_from_big_endian(&amount);
        let mut trace = FinalChainNativeRawTrace::new(state);

        // The only zero-read business failures precede all validator lookups.
        let early_failure = (self.pending_period
            > self.final_chain.rewards_config.fix_redelegate_block_num
            && from == to)
            || (self.final_chain.aspen_part_two_active(self.pending_period)
                && amount_value.is_zero());
        if !early_failure {
            self.authenticate_redelegate_validator(from, &mut trace)?;
            if before.total_stakes.contains_key(&from) {
                authenticate(
                    &mut trace,
                    rewards_key(from),
                    ExpectedRaw::Exact(encode_rewards(before, from)),
                    "source rewards",
                )?;
                self.authenticate_redelegate_validator(to, &mut trace)?;
                if let Some(to_stake) = before.total_stakes.get(&to) {
                    authenticate(
                        &mut trace,
                        rewards_key(to),
                        ExpectedRaw::Exact(encode_rewards(before, to)),
                        "destination rewards",
                    )?;
                    let maximum = self.final_chain.dpos_validator_maximum_stake.as_u256();
                    let exceeds_cap = !maximum.is_zero()
                        && to_stake
                            .as_u256()
                            .checked_add(amount_value)
                            .is_none_or(|value| value > maximum);
                    if !exceeds_cap {
                        authenticate_delegation(before, from, delegator, &mut trace)?;
                    }
                }
            }
        }
        // Never let a semantic failure escape before its raw authentication.
        let failure = self
            .final_chain
            .dpos_redelegate_contract_failure(
                before,
                delegator,
                from,
                to,
                amount_value,
                self.pending_period,
            )
            .map_err(map_kernel_error)?;
        if let Some(error) = failure {
            return Ok(redelegate_result(
                DposApplyOutcome::mutation_contract_failure(error),
                quote,
                Vec::new(),
            ));
        }

        if self.final_chain.aspen_part_two_active(self.pending_period)
            && (self.final_chain.cacti_active(self.pending_period)
                || self.historical_positive_source_redelegate(delegator, from, to, amount_value)?)
        {
            return self.invoke_current_redelegate(
                DposTransaction::Redelegate {
                    delegator,
                    from,
                    to,
                    amount,
                },
                quote,
                state,
                trace,
            );
        }

        // The measured reward-bearing partial has its own finite authority
        // profile. Every zero-reward path retains its existing authentication.
        if before
            .delegator_rewards
            .get(&from)
            .is_some_and(|pool| !pool.is_zero())
        {
            return self.invoke_rewarded_partial(
                DposTransaction::Redelegate {
                    delegator,
                    from,
                    to,
                    amount,
                },
                quote,
                state,
                trace,
            );
        }

        let source_principal = delegation(before, from, delegator)
            .ok_or_else(|| domain("redelegation source principal is absent"))?;
        let full_new =
            amount_value == source_principal && delegation(before, to, delegator).is_none();
        // Removal leaves a borrowed empty slice or the single retained member.
        // Source-last still needs the shared current-node predicate below.
        let original_members = before
            .delegator_validators
            .get(&delegator)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let intermediate_members = match original_members {
            [source] if *source == from => Some(&original_members[1..]),
            [source, third]
                if *source == from
                    && *third != from
                    && *third != to
                    && delegation(before, *third, delegator)
                        .is_some_and(|principal| !principal.is_zero()) =>
            {
                Some(&original_members[1..])
            }
            [third, source]
                if *source == from
                    && *third != from
                    && *third != to
                    && delegation(before, *third, delegator)
                        .is_some_and(|principal| !principal.is_zero()) =>
            {
                Some(&original_members[..1])
            }
            _ => None,
        };
        if !self.final_chain.magnolia_active(self.pending_period)
            || !self.final_chain.ficus_active_at(self.pending_period)
            || self.pending_period <= self.final_chain.rewards_config.fix_redelegate_block_num
            || from == to
            || (amount_value.is_zero()
                && (source_principal.is_zero() || delegation(before, to, delegator).is_none()))
            || amount_value > source_principal
            // Duplicate and longer removal/append topologies remain excluded.
            || (full_new && intermediate_members.is_none())
            || delegation(before, to, delegator).is_some_and(|value| value.is_zero())
            || before
                .total_stakes
                .get(&from)
                .is_none_or(|value| value.as_u256() <= amount_value)
            || before
                .total_stakes
                .get(&to)
                .is_none_or(StoredDposTokenAmount::is_zero)
        {
            return Err(FinalChainNativeSessionError::CustodyScopeUnsupported);
        }
        if !before.delegation_ledger_history_complete
            || !before.redelegate_same_validator_history_complete
        {
            return Err(FinalChainNativeSessionError::CustodyScopeUnsupported);
        }
        validate_dpos_principal_ledger(before).map_err(map_kernel_error)?;
        if full_new {
            // Keep both-absent profiles and admit only the separately measured
            // source-current alias shape through shared kernel eligibility.
            let current = before
                .reward_reference_graph
                .current_block()
                .map_err(domain)?;
            let bounded_source = self
                .final_chain
                .bounded_redelegate_loaded_source_node(
                    before,
                    delegator,
                    from,
                    to,
                    amount_value,
                    self.pending_period,
                )
                .map_err(map_kernel_error)?;
            if original_members.len() == 2
                && original_members[1] == from
                && bounded_source.is_none()
                && !self.bounded_source_last_absent(delegator, from, to, amount_value)?
            {
                return Err(FinalChainNativeSessionError::CustodyScopeUnsupported);
            }
            for validator in [from, to] {
                match before.reward_reference_graph.load_node(&NodeKey {
                    validator,
                    block: current,
                }) {
                    Ok(_) if validator == from && bounded_source.is_some() => {}
                    Ok(_) => return Err(FinalChainNativeSessionError::CustodyScopeUnsupported),
                    Err(DposRewardGraphError::MissingNode { .. }) => {}
                    Err(error) => return Err(domain(error)),
                }
            }
        }
        let both_current_three = amount_value == source_principal
            && !full_new
            && self
                .final_chain
                .bounded_both_current_three_loaded_source_node(
                    before,
                    delegator,
                    from,
                    to,
                    amount_value,
                    self.pending_period,
                )
                .map_err(map_kernel_error)?
                .is_some();
        let both_current_four = amount_value == source_principal
            && !full_new
            && self
                .final_chain
                .bounded_both_current_four_loaded_source_node(
                    before,
                    delegator,
                    from,
                    to,
                    amount_value,
                    self.pending_period,
                )
                .map_err(map_kernel_error)?
                .is_some();
        if amount_value == source_principal && !full_new {
            let current = before
                .reward_reference_graph
                .current_block()
                .map_err(domain)?;
            match before.reward_reference_graph.load_node(&NodeKey {
                validator: from,
                block: current,
            }) {
                Ok(_) => {
                    if self
                        .final_chain
                        .bounded_existing_destination_loaded_source_node(
                            before,
                            delegator,
                            from,
                            to,
                            amount_value,
                            self.pending_period,
                        )
                        .map_err(map_kernel_error)?
                        .is_none()
                        && !both_current_three
                        && !both_current_four
                    {
                        return Err(FinalChainNativeSessionError::CustodyScopeUnsupported);
                    }
                }
                Err(DposRewardGraphError::MissingNode { .. }) => {}
                Err(error) => return Err(domain(error)),
            }
        }
        authenticate_delegation(before, to, delegator, &mut trace)?;
        for validator in [from, to] {
            authenticate_reward_scope(before, validator, delegator, &mut trace)?;
            authenticate_membership(
                &before.validator_order,
                &before.total_stakes.keys().copied().collect::<Vec<_>>(),
                &[0, 5],
                validator,
                &mut trace,
            )?;
            let members = before
                .delegator_validators
                .get(&delegator)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let expected = before
                .delegations
                .iter()
                .filter_map(|(validator, rows)| rows.contains_key(&delegator).then_some(*validator))
                .collect::<Vec<_>>();
            if delegation(before, validator, delegator).is_some() {
                authenticate_membership(
                    members,
                    &expected,
                    &delegator_validators_prefix(delegator),
                    validator,
                    &mut trace,
                )?;
            } else {
                authenticate_new_membership(
                    members,
                    &expected,
                    &delegator_validators_prefix(delegator),
                    validator,
                    &mut trace,
                )?;
            }
        }

        if both_current_three {
            // Bind the extra identities and current cursors used only by the
            // count3 predicate. Existing profiles keep their authentication stream.
            let owner = before.validator_metadata[&from].owner;
            for prefix in [&[0, 5][..], &delegator_validators_prefix(owner)] {
                authenticate(
                    &mut trace,
                    iterable_count_key(prefix),
                    ExpectedRaw::Exact(2_u32.to_le_bytes().to_vec()),
                    "count3 ordered membership count",
                )?;
                for (position, validator) in [(1, from), (2, to)] {
                    authenticate(
                        &mut trace,
                        iterable_item_key(prefix, position),
                        ExpectedRaw::Exact(validator.to_vec()),
                        "count3 ordered membership item",
                    )?;
                }
            }
            for validator in [from, to] {
                authenticate(
                    &mut trace,
                    validator_owner_key(validator),
                    ExpectedRaw::Exact(owner.to_vec()),
                    "count3 validator owner",
                )?;
                authenticate_delegation(before, validator, owner, &mut trace)?;
                authenticate_reward_scope(before, validator, owner, &mut trace)?;
                authenticate_membership(
                    &[from, to],
                    &[from, to],
                    &delegator_validators_prefix(owner),
                    validator,
                    &mut trace,
                )?;
                authenticate(
                    &mut trace,
                    reward_node_key(validator, 0),
                    ExpectedRaw::Empty,
                    "count3 deleted genesis node",
                )?;
            }
        }

        if both_current_four {
            // Bind the extra identities and current cursors used only by the
            // count4 predicate. Existing profiles keep their authentication stream.
            let owner = before.validator_metadata[&from].owner;
            for prefix in [&[0, 5][..], &delegator_validators_prefix(owner)] {
                authenticate(
                    &mut trace,
                    iterable_count_key(prefix),
                    ExpectedRaw::Exact(2_u32.to_le_bytes().to_vec()),
                    "count4 ordered membership count",
                )?;
                for (position, validator) in [(1, from), (2, to)] {
                    authenticate(
                        &mut trace,
                        iterable_item_key(prefix, position),
                        ExpectedRaw::Exact(validator.to_vec()),
                        "count4 ordered membership item",
                    )?;
                }
            }
            for validator in [from, to] {
                authenticate(
                    &mut trace,
                    validator_owner_key(validator),
                    ExpectedRaw::Exact(owner.to_vec()),
                    "count4 validator owner",
                )?;
                authenticate_delegation(before, validator, owner, &mut trace)?;
                authenticate_reward_scope(before, validator, owner, &mut trace)?;
                authenticate_membership(
                    &[from, to],
                    &[from, to],
                    &delegator_validators_prefix(owner),
                    validator,
                    &mut trace,
                )?;
                authenticate(
                    &mut trace,
                    reward_node_key(validator, 0),
                    ExpectedRaw::Empty,
                    "count4 deleted genesis node",
                )?;
            }
        }

        let mut next = before.clone();
        // An empty account context cannot read accounts or produce effects.
        let mut accounts = StagedDposAccountPort::new([]).map_err(map_kernel_error)?;
        let outcome = self
            .final_chain
            .apply_dpos_redelegate(
                &mut next,
                &mut accounts,
                delegator,
                from,
                to,
                amount,
                self.pending_period,
            )
            .map_err(map_kernel_error)?;
        if outcome.status_code != 1 || !accounts.into_mutations().is_empty() {
            return Err(domain(
                "authenticated redelegation kernel violated its success scope",
            ));
        }
        self.serialize_undelegate_principal(delegator, from, before, &next, &mut trace)?;
        if full_new {
            // Source removal leaves the retained member in the intermediate
            // order. Preserve original delegation/reward authority
            // while appending into the authenticated intermediate order.
            self.serialize_delegate_with_membership(
                delegator,
                to,
                before,
                &next,
                Some(
                    intermediate_members
                        .ok_or(FinalChainNativeSessionError::CustodyScopeUnsupported)?,
                ),
                &mut trace,
            )?;
        } else {
            self.serialize_delegate(delegator, to, before, &next, &mut trace)?;
        }
        self.dpos_state = next;
        Ok(redelegate_result(outcome, quote, trace.finish()))
    }
}
