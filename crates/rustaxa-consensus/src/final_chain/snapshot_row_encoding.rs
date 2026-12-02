//! Encodes deterministic DPoS snapshot row collections.

use super::*;

pub(super) fn append_stored_dpos_token_amount_map(
    stream: &mut rlp::RlpStream,
    map: &DposPrincipalRows,
) {
    stream.begin_list(map.len());
    for (address, value) in map {
        stream.begin_list(2);
        stream.append(&address.as_slice());
        stream.append(&value.to_snapshot_bytes().as_slice());
    }
}

pub(super) fn append_reward_index_map(stream: &mut rlp::RlpStream, map: &DposRewardIndexRows) {
    stream.begin_list(map.len());
    for (address, value) in map {
        stream.begin_list(2);
        stream.append(&address.as_slice());
        stream.append(&value.to_snapshot_bytes().as_slice());
    }
}

pub(super) fn append_nested_reward_index_map(
    stream: &mut rlp::RlpStream,
    map: &DposDelegationRewardCursors,
) {
    stream.begin_list(map.len());
    for (outer, values) in map {
        stream.begin_list(2);
        stream.append(&outer.as_slice());
        stream.begin_list(values.len());
        for (inner, value) in values {
            stream.begin_list(2);
            stream.append(&inner.as_slice());
            stream.append(&value.to_snapshot_bytes().as_slice());
        }
    }
}

pub(super) fn append_validator_metadata_map(
    stream: &mut rlp::RlpStream,
    map: &BTreeMap<[u8; 20], DposValidatorMetadata>,
) {
    stream.begin_list(map.len());
    for (address, metadata) in map {
        stream.begin_list(6);
        stream.append(&address.as_slice());
        stream.append(&metadata.owner.as_slice());
        stream.append(&metadata.commission);
        stream.append(&metadata.last_commission_change);
        stream.append(&metadata.description.as_slice());
        stream.append(&metadata.endpoint.as_slice());
    }
}

pub(super) fn append_address_vec(stream: &mut rlp::RlpStream, addresses: &[[u8; 20]]) {
    stream.begin_list(addresses.len());
    for address in addresses {
        stream.append(&address.as_slice());
    }
}

pub(super) fn append_address_fixed_hash_map(
    stream: &mut rlp::RlpStream,
    map: &BTreeMap<[u8; 20], [u8; 32]>,
) {
    stream.begin_list(map.len());
    for (address, value) in map {
        stream.begin_list(2);
        stream.append(&address.as_slice());
        stream.append(&value.as_slice());
    }
}

pub(super) fn append_vote_count_map(stream: &mut rlp::RlpStream, map: &BTreeMap<[u8; 20], u64>) {
    stream.begin_list(map.len());
    for (address, vote_count) in map {
        stream.begin_list(2);
        stream.append(&address.as_slice());
        stream.append(vote_count);
    }
}

pub(super) fn append_delegations_map(stream: &mut rlp::RlpStream, map: &DposDelegations) {
    stream.begin_list(map.len());
    for (validator, delegations) in map {
        stream.begin_list(2);
        stream.append(&validator.as_slice());
        stream.begin_list(delegations.len());
        for (delegator, stake) in delegations {
            stream.begin_list(2);
            stream.append(&delegator.as_slice());
            stream.append(&stake.to_snapshot_bytes().as_slice());
        }
    }
}

pub(super) fn append_delegator_validators_map(
    stream: &mut rlp::RlpStream,
    map: &DposDelegatorValidators,
) {
    stream.begin_list(map.len());
    for (delegator, validators) in map {
        stream.begin_list(2);
        stream.append(&delegator.as_slice());
        stream.begin_list(validators.len());
        for validator in validators {
            stream.append(&validator.as_slice());
        }
    }
}

pub(super) fn append_undelegations_v2_map(stream: &mut rlp::RlpStream, map: &DposUndelegationsV2) {
    stream.begin_list(map.len());
    for (delegator, validator_groups) in map {
        stream.begin_list(2);
        stream.append(&delegator.as_slice());
        stream.begin_list(validator_groups.len());
        for group in validator_groups {
            stream.begin_list(2);
            stream.append(&group.validator.as_slice());
            stream.begin_list(group.entries.len());
            for entry in &group.entries {
                stream.begin_list(3);
                stream.append(&entry.id);
                stream.append(&entry.amount.to_snapshot_bytes().as_slice());
                stream.append(&entry.block);
            }
        }
    }
}

pub(super) fn append_address_u64_map(stream: &mut rlp::RlpStream, map: &BTreeMap<[u8; 20], u64>) {
    stream.begin_list(map.len());
    for (address, value) in map {
        stream.begin_list(2);
        stream.append(&address.as_slice());
        stream.append(value);
    }
}

pub(super) fn append_fixed_hash_set(stream: &mut rlp::RlpStream, values: &BTreeSet<[u8; 32]>) {
    stream.begin_list(values.len());
    for value in values {
        stream.append(&value.as_slice());
    }
}

pub(super) fn append_undelegations_map(stream: &mut rlp::RlpStream, map: &DposUndelegations) {
    stream.begin_list(map.len());
    for (delegator, undelegations) in map {
        stream.begin_list(2);
        stream.append(&delegator.as_slice());
        stream.begin_list(undelegations.len());
        for entry in undelegations {
            stream.begin_list(3);
            stream.append(&entry.validator.as_slice());
            stream.append(&entry.amount.to_snapshot_bytes().as_slice());
            stream.append(&entry.block);
        }
    }
}
