//! Delegation and undelegation principal serialization.

use super::*;

impl FinalChainNativeSession<'_> {
    pub(super) fn serialize_delegate(
        &self,
        delegator: [u8; 20],
        validator: [u8; 20],
        before: &DposSnapshot,
        after: &DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        self.serialize_delegate_with_membership(delegator, validator, before, after, None, trace)
    }

    /// Serialize delegation effects using the original principal/reward snapshot.
    /// An explicit membership order names the intermediate state after a source
    /// removal in the same trace. All other callers use the original order.
    /// Checked writes authenticate the current trace, preserve ordered repeated
    /// keys, and return an error before the enclosing owner publishes effects.
    pub(super) fn serialize_delegate_with_membership(
        &self,
        delegator: [u8; 20],
        validator: [u8; 20],
        before: &DposSnapshot,
        after: &DposSnapshot,
        membership_before: Option<&[[u8; 20]]>,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        let mut nodes = NodeTrace::new(before)?;
        let current_block = before
            .reward_reference_graph
            .current_block()
            .map_err(domain)?;
        if !nodes.contains(validator, current_block) {
            let head = before
                .reward_reference_graph
                .read_validator_head(&validator)
                .map_err(domain)?;
            nodes.decrement_and_write(validator, head, trace)?;
        }

        let prior_delegation = delegation(before, validator, delegator);
        if prior_delegation.is_none() {
            checked_put(
                trace,
                delegation_key(validator, delegator),
                ExpectedRaw::Empty,
                encode_delegation(after, validator, delegator)?,
                "new delegation",
            )?;
            let before_items = membership_before
                .unwrap_or_else(|| {
                    before
                        .delegator_validators
                        .get(&delegator)
                        .map(Vec::as_slice)
                        .unwrap_or_default()
                })
                .iter()
                .map(|address| address.to_vec())
                .collect::<Vec<_>>();
            create_iterable(
                trace,
                &delegator_validators_prefix(delegator),
                &before_items,
                validator.to_vec(),
            )?;
        } else {
            let cursor = before
                .reward_reference_graph
                .read_cursor(&validator, &delegator)
                .map_err(domain)?;
            nodes.decrement_and_write(validator, cursor, trace)?;
            checked_put(
                trace,
                delegation_key(validator, delegator),
                ExpectedRaw::Exact(encode_delegation(before, validator, delegator)?),
                encode_delegation(after, validator, delegator)?,
                "existing delegation",
            )?;
        }

        nodes.write_final(validator, current_block, after, trace)?;
        self.put_validator(before, after, validator, trace)?;
        put_rewards(before, after, validator, trace)
    }

    pub(super) fn serialize_undelegate_v2(
        &self,
        delegator: [u8; 20],
        validator: [u8; 20],
        before: &DposSnapshot,
        after: &DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        self.serialize_undelegate_principal(delegator, validator, before, after, trace)?;
        create_v2_queue(before, after, delegator, validator, trace)
    }

    pub(super) fn serialize_undelegate_v1(
        &self,
        delegator: [u8; 20],
        validator: [u8; 20],
        before: &DposSnapshot,
        after: &DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        self.serialize_undelegate_principal(delegator, validator, before, after, trace)?;
        create_v1_queue(before, after, delegator, validator, trace)
    }

    pub(super) fn serialize_undelegate_principal(
        &self,
        delegator: [u8; 20],
        validator: [u8; 20],
        before: &DposSnapshot,
        after: &DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        self.serialize_principal_removal(delegator, validator, before, after, trace, false)
    }

    pub(super) fn serialize_principal_removal(
        &self,
        delegator: [u8; 20],
        validator: [u8; 20],
        before: &DposSnapshot,
        after: &DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
        omit_checkpoint: bool,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        let mut nodes = NodeTrace::new(before)?;
        let current_block = before
            .reward_reference_graph
            .current_block()
            .map_err(domain)?;
        if !nodes.contains(validator, current_block) {
            let head = before
                .reward_reference_graph
                .read_validator_head(&validator)
                .map_err(domain)?;
            nodes.decrement_and_write(validator, head, trace)?;
        }
        let cursor = before
            .reward_reference_graph
            .read_cursor(&validator, &delegator)
            .map_err(domain)?;
        nodes.decrement_and_write(validator, cursor, trace)?;

        let prior = encode_delegation(before, validator, delegator)?;
        if delegation(after, validator, delegator).is_some() {
            checked_put(
                trace,
                delegation_key(validator, delegator),
                ExpectedRaw::Exact(prior),
                encode_delegation(after, validator, delegator)?,
                "partial undelegation delegation",
            )?;
        } else {
            checked_put(
                trace,
                delegation_key(validator, delegator),
                ExpectedRaw::Exact(prior),
                Vec::new(),
                "removed delegation",
            )?;
            let before_items = before
                .delegator_validators
                .get(&delegator)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|address| address.to_vec())
                .collect::<Vec<_>>();
            remove_iterable(
                trace,
                &delegator_validators_prefix(delegator),
                &before_items,
                &validator,
            )?;
        }

        if omit_checkpoint {
            return self.put_validator(before, after, validator, trace);
        }
        nodes.write_final(validator, current_block, after, trace)?;
        self.put_validator(before, after, validator, trace)?;
        put_rewards(before, after, validator, trace)
    }
}
