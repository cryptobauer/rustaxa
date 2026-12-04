//! Physical keys and encodings for DPoS custody rows.

use super::*;

impl FinalChainNativeSession<'_> {
    pub(in crate::final_chain::native_session) fn serialize_deleted_validator(
        &self,
        validator: [u8; 20],
        before: &DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        self.serialize_deleted_validator_rows(validator, before, trace)?;
        let mut nodes = NodeTrace::new(before)?;
        let head = before
            .reward_reference_graph
            .read_validator_head(&validator)
            .map_err(domain)?;
        nodes.decrement_and_write(validator, head, trace)
    }

    pub(super) fn serialize_deleted_validator_rows(
        &self,
        validator: [u8; 20],
        before: &DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        let metadata = before
            .validator_metadata
            .get(&validator)
            .ok_or_else(|| domain("successful validator deletion lost its prior metadata"))?;
        let vrf_key = before
            .vrf_keys
            .get(&validator)
            .ok_or_else(|| domain("successful validator deletion lost its prior VRF key"))?;
        checked_put(
            trace,
            validator_key(validator),
            ExpectedRaw::OneOf(self.validator_input_encodings(before, validator)?),
            Vec::new(),
            "deleted validator",
        )?;
        checked_put(
            trace,
            validator_info_key(validator),
            ExpectedRaw::Exact(encode_validator_info(metadata)),
            Vec::new(),
            "deleted validator info",
        )?;
        checked_put(
            trace,
            validator_owner_key(validator),
            ExpectedRaw::Exact(metadata.owner.to_vec()),
            Vec::new(),
            "deleted validator owner",
        )?;
        checked_put(
            trace,
            validator_vrf_key(validator),
            ExpectedRaw::Exact(vrf_key.to_vec()),
            Vec::new(),
            "deleted validator VRF key",
        )?;
        checked_put(
            trace,
            rewards_key(validator),
            ExpectedRaw::Exact(encode_rewards(before, validator)),
            Vec::new(),
            "deleted validator rewards",
        )?;
        let validators = before
            .validator_order
            .iter()
            .map(|address| address.to_vec())
            .collect::<Vec<_>>();
        remove_iterable(trace, &[0, 5], &validators, &validator)
    }

    pub(in crate::final_chain::native_session) fn put_validator(
        &self,
        before: &DposSnapshot,
        after: &DposSnapshot,
        validator: [u8; 20],
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        checked_put(
            trace,
            validator_key(validator),
            ExpectedRaw::OneOf(self.validator_input_encodings(before, validator)?),
            self.encode_validator_row(after, validator)?,
            "validator",
        )
    }

    pub(super) fn validator_input_encodings(
        &self,
        snapshot: &DposSnapshot,
        validator: [u8; 20],
    ) -> std::result::Result<Vec<Vec<u8>>, FinalChainNativeSessionError> {
        if matches!(
            snapshot.validator_row_authority,
            ValidatorRowAuthority::Complete(_)
        ) {
            return Ok(vec![self.encode_validator_row(snapshot, validator)?]);
        }
        let (stake, commission, last_change, reward_head, undelegations_count) =
            self.validator_facts(snapshot, validator)?;
        let mut legacy = rlp::RlpStream::new_list(4);
        legacy
            .append(&stake)
            .append(&commission)
            .append(&last_change)
            .append(&reward_head);
        let legacy = legacy.out().to_vec();
        let encoded = self.encode_validator_row(snapshot, validator)?;
        if self.final_chain.magnolia_active(self.pending_period)
            && undelegations_count == 0
            && !snapshot
                .retained_undelegation_counts
                .contains_key(&validator)
        {
            Ok(vec![encoded, legacy])
        } else {
            Ok(vec![encoded])
        }
    }
}

pub(super) fn delegation(
    snapshot: &DposSnapshot,
    validator: [u8; 20],
    delegator: [u8; 20],
) -> Option<U256> {
    snapshot
        .delegations
        .get(&validator)
        .and_then(|delegations| delegations.get(&delegator))
        .map(StoredDposTokenAmount::as_u256)
}

pub(in crate::final_chain::native_session) fn encode_delegation(
    snapshot: &DposSnapshot,
    validator: [u8; 20],
    delegator: [u8; 20],
) -> std::result::Result<Vec<u8>, FinalChainNativeSessionError> {
    let stake = delegation(snapshot, validator, delegator)
        .ok_or_else(|| domain("delegation row is absent"))?;
    let block = snapshot
        .reward_reference_graph
        .read_cursor(&validator, &delegator)
        .map_err(domain)?;
    let mut row = rlp::RlpStream::new_list(2);
    row.append(&stake).append(&block);
    Ok(row.out().to_vec())
}

pub(in crate::final_chain::native_session) fn encode_node(node: &Node) -> Vec<u8> {
    let reward = node.reward_per_stake.to_canonical_bytes();
    let mut row = rlp::RlpStream::new_list(2);
    row.append(&reward.as_slice()).append(&node.count);
    row.out().to_vec()
}

pub(in crate::final_chain::native_session) fn put_rewards(
    before: &DposSnapshot,
    after: &DposSnapshot,
    validator: [u8; 20],
    trace: &mut FinalChainNativeRawTrace<'_>,
) -> std::result::Result<(), FinalChainNativeSessionError> {
    checked_put(
        trace,
        rewards_key(validator),
        ExpectedRaw::Exact(encode_rewards(before, validator)),
        encode_rewards(after, validator),
        "validator rewards",
    )
}

pub(in crate::final_chain::native_session) fn encode_rewards(
    snapshot: &DposSnapshot,
    validator: [u8; 20],
) -> Vec<u8> {
    let mut row = rlp::RlpStream::new_list(2);
    row.append(
        &snapshot
            .delegator_rewards
            .get(&validator)
            .map(StoredDposTokenAmount::as_u256)
            .unwrap_or_default(),
    );
    row.append(
        &snapshot
            .commission_rewards
            .get(&validator)
            .map(StoredDposTokenAmount::as_u256)
            .unwrap_or_default(),
    );
    row.out().to_vec()
}

pub(in crate::final_chain::native_session) fn validator_key(
    validator: [u8; 20],
) -> ConcreteStorageKey {
    ConcreteStorageKey(concrete_storage_key(&[&[0, 0], &validator]))
}

pub(in crate::final_chain::native_session) fn validator_info_key(
    validator: [u8; 20],
) -> ConcreteStorageKey {
    ConcreteStorageKey(concrete_storage_key(&[&[0, 1], &validator]))
}

pub(in crate::final_chain::native_session) fn rewards_key(
    validator: [u8; 20],
) -> ConcreteStorageKey {
    ConcreteStorageKey(concrete_storage_key(&[&[0, 2], &validator]))
}

pub(in crate::final_chain::native_session) fn validator_owner_key(
    validator: [u8; 20],
) -> ConcreteStorageKey {
    ConcreteStorageKey(concrete_storage_key(&[&[0, 3], &validator]))
}

pub(in crate::final_chain::native_session) fn validator_vrf_key(
    validator: [u8; 20],
) -> ConcreteStorageKey {
    ConcreteStorageKey(concrete_storage_key(&[&[0, 4], &validator]))
}

pub(in crate::final_chain::native_session) fn delegation_key(
    validator: [u8; 20],
    delegator: [u8; 20],
) -> ConcreteStorageKey {
    ConcreteStorageKey(concrete_storage_key(&[&[2, 0], &validator, &delegator]))
}

pub(in crate::final_chain::native_session) fn reward_node_key(
    validator: [u8; 20],
    block: u64,
) -> ConcreteStorageKey {
    let block = concrete_bigint_u64_bytes(block);
    ConcreteStorageKey(concrete_storage_key(&[&[1], &validator, &block]))
}

pub(in crate::final_chain::native_session) fn last_v2_id_key(
    delegator: [u8; 20],
) -> ConcreteStorageKey {
    ConcreteStorageKey(concrete_storage_key(&[&[3, 4], &delegator]))
}

pub(in crate::final_chain::native_session) fn undelegation_v2_key(
    delegator: [u8; 20],
    validator: [u8; 20],
    id: u64,
) -> ConcreteStorageKey {
    ConcreteStorageKey(concrete_storage_key(&[
        &[3, 0],
        &delegator,
        &validator,
        &id.to_le_bytes(),
    ]))
}

pub(in crate::final_chain::native_session) fn undelegation_v1_key(
    delegator: [u8; 20],
    validator: [u8; 20],
) -> ConcreteStorageKey {
    ConcreteStorageKey(concrete_storage_key(&[&[3, 0], &validator, &delegator]))
}

/// Returns the pinned caller-validator iterable prefix for one exact address.
/// Pure layout construction; no storage read, mutation or failure is possible.
pub(in crate::final_chain::native_session) fn delegator_validators_prefix(
    delegator: [u8; 20],
) -> Vec<u8> {
    [&[2, 1][..], &delegator].concat()
}

pub(in crate::final_chain::native_session) fn undelegation_validators_prefix(
    delegator: [u8; 20],
) -> Vec<u8> {
    [&[3, 2][..], &delegator].concat()
}

pub(in crate::final_chain::native_session) fn undelegation_v1_validators_prefix(
    delegator: [u8; 20],
) -> Vec<u8> {
    [&[3, 1][..], &delegator].concat()
}

pub(in crate::final_chain::native_session) fn undelegation_ids_prefix(
    delegator: [u8; 20],
    validator: [u8; 20],
) -> Vec<u8> {
    [&[3, 3][..], &delegator, &validator].concat()
}

/// Hashes a prefix and LE32 one-based item position using effective suffix2.
/// The pinned Go slice alias determines this layout. Callers validate bounds;
/// this pure key builder accepts any u32 and has no state or error path.
pub(in crate::final_chain::native_session) fn iterable_item_key(
    prefix: &[u8],
    position: u32,
) -> ConcreteStorageKey {
    ConcreteStorageKey(concrete_storage_key(&[
        prefix,
        &[2],
        &position.to_le_bytes(),
    ]))
}

pub(in crate::final_chain::native_session) fn iterable_position_key(
    prefix: &[u8],
    item: &[u8],
) -> ConcreteStorageKey {
    ConcreteStorageKey(concrete_storage_key(&[prefix, &[2], item]))
}

/// Returns the suffix1 count key for an already selected iterable prefix.
/// The stored value is LE32; this pure builder neither reads nor validates it.
pub(in crate::final_chain::native_session) fn iterable_count_key(
    prefix: &[u8],
) -> ConcreteStorageKey {
    ConcreteStorageKey(concrete_storage_key(&[prefix, &[1]]))
}

pub(in crate::final_chain::native_session) fn encode_validator_info(
    metadata: &DposValidatorMetadata,
) -> Vec<u8> {
    let mut row = rlp::RlpStream::new_list(2);
    row.append(&metadata.description.as_slice())
        .append(&metadata.endpoint.as_slice());
    row.out().to_vec()
}
