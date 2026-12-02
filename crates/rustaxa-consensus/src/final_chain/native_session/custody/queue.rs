//! V1 and V2 undelegation queue persistence.

use super::*;

#[derive(Clone, Copy)]
struct V2QueueEntry {
    delegator: [u8; 20],
    validator: [u8; 20],
    id: u64,
}

#[derive(Clone, Copy)]
enum QueueRemovalPurpose {
    Confirmation,
    Cancellation,
}

impl FinalChainNativeSession<'_> {
    pub(super) fn serialize_confirm_v1(
        &self,
        delegator: [u8; 20],
        validator: [u8; 20],
        before: &DposSnapshot,
        after: &DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        if !self.final_chain.magnolia_active(self.pending_period) {
            return self.serialize_remove_v1_queue(
                delegator,
                validator,
                before,
                trace,
                "successful V1 confirmation lost its prior queue entry",
                "confirmed V1 undelegation",
            );
        }
        if before.total_stakes.contains_key(&validator) {
            let observed = trace.current(DPOS_CONTRACT_ADDRESS, validator_key(validator))?;
            if !ExpectedRaw::OneOf(self.validator_input_encodings(before, validator)?)
                .matches(&observed)
            {
                return Err(FinalChainNativeSessionError::RawIntegrity(
                    if after.total_stakes.contains_key(&validator) {
                        "validator raw/domain facts disagree"
                    } else {
                        "deleted validator raw/domain facts disagree"
                    }
                    .into(),
                ));
            }
            let rewards = trace.current(DPOS_CONTRACT_ADDRESS, rewards_key(validator))?;
            if !ExpectedRaw::Exact(encode_rewards(before, validator)).matches(&rewards) {
                return Err(FinalChainNativeSessionError::RawIntegrity(
                    if after.total_stakes.contains_key(&validator) {
                        "confirmation rewards raw/domain facts disagree"
                    } else {
                        "deleted validator rewards raw/domain facts disagree"
                    }
                    .into(),
                ));
            }
        }
        self.serialize_remove_v1_queue(
            delegator,
            validator,
            before,
            trace,
            "successful V1 confirmation lost its prior queue entry",
            "confirmed V1 undelegation",
        )?;

        if after.total_stakes.contains_key(&validator) {
            if self.final_chain.ficus_active_at(self.pending_period) {
                self.put_validator(before, after, validator, trace)
            } else {
                Ok(())
            }
        } else if before.total_stakes.contains_key(&validator) {
            self.serialize_deleted_validator(validator, before, trace)
        } else {
            // A pre-Magnolia full undelegation may already have removed the
            // validator while retaining its V1 custody object. Go skips the
            // Magnolia validator branch when that legacy object is confirmed.
            Ok(())
        }
    }

    pub(super) fn serialize_cancel_v1(
        &self,
        delegator: [u8; 20],
        validator: [u8; 20],
        before: &DposSnapshot,
        after: &DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        self.serialize_remove_v1_queue(
            delegator,
            validator,
            before,
            trace,
            "successful V1 cancellation lost its prior queue entry",
            "canceled V1 undelegation",
        )?;
        self.serialize_delegate(delegator, validator, before, after, trace)
    }

    fn serialize_remove_v1_queue(
        &self,
        delegator: [u8; 20],
        validator: [u8; 20],
        before: &DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
        missing_entry: &'static str,
        row_label: &'static str,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        let entry =
            find_undelegation(before, delegator, validator).ok_or_else(|| domain(missing_entry))?;
        checked_put(
            trace,
            undelegation_v1_key(delegator, validator),
            ExpectedRaw::Exact(encode_undelegation_v1(entry)),
            Vec::new(),
            row_label,
        )?;

        let before_entries = before
            .undelegations
            .get(&delegator)
            .cloned()
            .unwrap_or_default();
        let validators = before_entries
            .iter()
            .map(|entry| entry.validator.to_vec())
            .collect::<Vec<_>>();
        remove_iterable(
            trace,
            &undelegation_v1_validators_prefix(delegator),
            &validators,
            &validator,
        )
    }

    pub(super) fn serialize_confirm_v2(
        &self,
        delegator: [u8; 20],
        validator: [u8; 20],
        id: u64,
        before: &DposSnapshot,
        after: &DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        if before.total_stakes.contains_key(&validator) {
            let observed = trace.current(DPOS_CONTRACT_ADDRESS, validator_key(validator))?;
            if !ExpectedRaw::OneOf(self.validator_input_encodings(before, validator)?)
                .matches(&observed)
            {
                return Err(FinalChainNativeSessionError::RawIntegrity(
                    if after.total_stakes.contains_key(&validator) {
                        "validator raw/domain facts disagree"
                    } else {
                        "deleted validator raw/domain facts disagree"
                    }
                    .into(),
                ));
            }
            let rewards = trace.current(DPOS_CONTRACT_ADDRESS, rewards_key(validator))?;
            if !ExpectedRaw::Exact(encode_rewards(before, validator)).matches(&rewards) {
                return Err(FinalChainNativeSessionError::RawIntegrity(
                    if after.total_stakes.contains_key(&validator) {
                        "confirmation rewards raw/domain facts disagree"
                    } else {
                        "deleted validator rewards raw/domain facts disagree"
                    }
                    .into(),
                ));
            }
        }
        self.serialize_remove_v2_queue(
            V2QueueEntry {
                delegator,
                validator,
                id,
            },
            before,
            after,
            trace,
            QueueRemovalPurpose::Confirmation,
        )?;

        if after.total_stakes.contains_key(&validator) {
            if self.final_chain.ficus_active_at(self.pending_period) {
                self.put_validator(before, after, validator, trace)
            } else {
                Ok(())
            }
        } else {
            self.serialize_deleted_validator(validator, before, trace)
        }
    }

    pub(super) fn serialize_cancel_v2(
        &self,
        delegator: [u8; 20],
        validator: [u8; 20],
        id: u64,
        before: &DposSnapshot,
        after: &DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        self.serialize_remove_v2_queue(
            V2QueueEntry {
                delegator,
                validator,
                id,
            },
            before,
            after,
            trace,
            QueueRemovalPurpose::Cancellation,
        )?;
        self.serialize_delegate(delegator, validator, before, after, trace)
    }

    fn serialize_remove_v2_queue(
        &self,
        entry_key: V2QueueEntry,
        before: &DposSnapshot,
        after: &DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
        purpose: QueueRemovalPurpose,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        let V2QueueEntry {
            delegator,
            validator,
            id,
        } = entry_key;
        let (missing_entry, row_label, missing_validator_queue) = match purpose {
            QueueRemovalPurpose::Confirmation => (
                "successful confirmation lost its prior queue entry",
                "confirmed V2 undelegation",
                "successful confirmation has no prior validator queue",
            ),
            QueueRemovalPurpose::Cancellation => (
                "successful V2 cancellation lost its prior queue entry",
                "canceled V2 undelegation",
                "successful cancellation has no prior validator queue",
            ),
        };
        let entry = find_undelegation_v2(before, delegator, validator, id)
            .ok_or_else(|| domain(missing_entry))?;
        checked_put(
            trace,
            undelegation_v2_key(delegator, validator, id),
            ExpectedRaw::Exact(encode_undelegation_v2(entry)),
            Vec::new(),
            row_label,
        )?;

        let before_groups = before
            .undelegations_v2
            .get(&delegator)
            .cloned()
            .unwrap_or_default();
        let group = before_groups
            .iter()
            .find(|group| group.validator == validator)
            .ok_or_else(|| domain(missing_validator_queue))?;
        let ids = group
            .entries
            .iter()
            .map(|entry| entry.id.to_le_bytes().to_vec())
            .collect::<Vec<_>>();
        remove_iterable(
            trace,
            &undelegation_ids_prefix(delegator, validator),
            &ids,
            &id.to_le_bytes(),
        )?;
        let group_remains = after
            .undelegations_v2
            .get(&delegator)
            .is_some_and(|groups| groups.iter().any(|group| group.validator == validator));
        if !group_remains {
            let validators = before_groups
                .iter()
                .map(|group| group.validator.to_vec())
                .collect::<Vec<_>>();
            remove_iterable(
                trace,
                &undelegation_validators_prefix(delegator),
                &validators,
                &validator,
            )?;
        }
        Ok(())
    }
}

pub(super) fn create_v2_queue(
    before: &DposSnapshot,
    after: &DposSnapshot,
    delegator: [u8; 20],
    validator: [u8; 20],
    trace: &mut FinalChainNativeRawTrace<'_>,
) -> std::result::Result<(), FinalChainNativeSessionError> {
    let previous_id = before
        .undelegation_v2_last_ids
        .get(&delegator)
        .copied()
        .unwrap_or_default();
    let id = after
        .undelegation_v2_last_ids
        .get(&delegator)
        .copied()
        .ok_or_else(|| domain("new V2 undelegation id is absent"))?;
    checked_put(
        trace,
        last_v2_id_key(delegator),
        if previous_id == 0 {
            ExpectedRaw::LittleEndianZero(8)
        } else {
            ExpectedRaw::Exact(previous_id.to_le_bytes().to_vec())
        },
        id.to_le_bytes().to_vec(),
        "V2 undelegation last id",
    )?;
    let entry = find_undelegation_v2(after, delegator, validator, id)
        .ok_or_else(|| domain("new V2 undelegation entry is absent"))?;
    checked_put(
        trace,
        undelegation_v2_key(delegator, validator, id),
        ExpectedRaw::Empty,
        encode_undelegation_v2(entry),
        "new V2 undelegation",
    )?;

    let before_groups = before
        .undelegations_v2
        .get(&delegator)
        .cloned()
        .unwrap_or_default();
    let prior_ids = before_groups
        .iter()
        .find(|group| group.validator == validator)
        .map(|group| {
            group
                .entries
                .iter()
                .map(|entry| entry.id.to_le_bytes().to_vec())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    create_iterable(
        trace,
        &undelegation_ids_prefix(delegator, validator),
        &prior_ids,
        id.to_le_bytes().to_vec(),
    )?;
    if prior_ids.is_empty() {
        let prior_validators = before_groups
            .iter()
            .map(|group| group.validator.to_vec())
            .collect::<Vec<_>>();
        create_iterable(
            trace,
            &undelegation_validators_prefix(delegator),
            &prior_validators,
            validator.to_vec(),
        )?;
    }
    Ok(())
}

pub(super) fn create_v1_queue(
    before: &DposSnapshot,
    after: &DposSnapshot,
    delegator: [u8; 20],
    validator: [u8; 20],
    trace: &mut FinalChainNativeRawTrace<'_>,
) -> std::result::Result<(), FinalChainNativeSessionError> {
    let entry = find_undelegation(after, delegator, validator)
        .ok_or_else(|| domain("new V1 undelegation entry is absent"))?;
    checked_put(
        trace,
        undelegation_v1_key(delegator, validator),
        ExpectedRaw::Empty,
        encode_undelegation_v1(entry),
        "new V1 undelegation",
    )?;
    let validators = before
        .undelegations
        .get(&delegator)
        .into_iter()
        .flatten()
        .map(|entry| entry.validator.to_vec())
        .collect::<Vec<_>>();
    create_iterable(
        trace,
        &undelegation_v1_validators_prefix(delegator),
        &validators,
        validator.to_vec(),
    )
}

fn encode_undelegation_v1(entry: &DposUndelegation) -> Vec<u8> {
    let mut row = rlp::RlpStream::new_list(2);
    row.append(&entry.amount.as_u256()).append(&entry.block);
    row.out().to_vec()
}

fn encode_undelegation_v2(entry: &DposUndelegationV2Entry) -> Vec<u8> {
    let mut base = rlp::RlpStream::new_list(2);
    base.append(&entry.amount.as_u256()).append(&entry.block);
    let base = base.out().to_vec();
    let mut row = rlp::RlpStream::new_list(2);
    row.append_raw(&base, 1).append(&entry.id);
    row.out().to_vec()
}
