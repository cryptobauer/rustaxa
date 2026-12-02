use super::*;

pub(super) fn stored_amount(value: U256) -> StoredDposTokenAmount {
    StoredDposTokenAmount::canonical_u256_after_mutation(value)
}

pub(super) fn stored_amount_bytes(bytes: &[u8]) -> StoredDposTokenAmount {
    StoredDposTokenAmount::from_snapshot_bytes(bytes, "test amount").unwrap()
}

pub(super) fn encode_pre_counter_schema24_golden(
    snapshot: &DposSnapshot,
) -> Result<Vec<u8>, anyhow::Error> {
    validate_dpos_principal_ledger(snapshot)?;
    let mut stream = rlp::RlpStream::new_list(24);
    append_stored_dpos_token_amount_map(&mut stream, &snapshot.total_stakes);
    append_stored_dpos_token_amount_map(&mut stream, &snapshot.commission_rewards);
    append_validator_metadata_map(&mut stream, &snapshot.validator_metadata);
    append_address_fixed_hash_map(&mut stream, &snapshot.vrf_keys);
    append_vote_count_map(&mut stream, &snapshot.vote_counts);
    stream.append(&snapshot.total_vote_count);
    append_delegations_map(&mut stream, &snapshot.delegations);
    append_stored_dpos_token_amount_map(&mut stream, &snapshot.delegator_rewards);
    match &snapshot.aspen_supply_state {
        AspenSupplyState::Unmigrated { minted_tokens } => {
            stream.append(&minted_tokens.to_snapshot_bytes());
            stream.append(&Vec::<u8>::new());
            stream.append(&0_u64);
        }
        AspenSupplyState::Migrated {
            total_supply,
            current_yield,
        } => {
            stream.append(&Vec::<u8>::new());
            stream.append(&total_supply.to_snapshot_bytes());
            stream.append(&current_yield.as_u64());
        }
    }
    append_reward_index_map(&mut stream, &snapshot.validator_reward_per_stake);
    append_nested_reward_index_map(&mut stream, &snapshot.delegation_reward_cursors);
    append_delegator_validators_map(&mut stream, &snapshot.delegator_validators);
    append_address_vec(&mut stream, &snapshot.validator_order);
    append_undelegations_v2_map(&mut stream, &snapshot.undelegations_v2);
    append_address_u64_map(&mut stream, &snapshot.undelegation_v2_last_ids);
    append_address_u64_map(&mut stream, &snapshot.slashing_jail_blocks);
    append_address_vec(&mut stream, &snapshot.slashing_jailed_validators);
    append_fixed_hash_set(&mut stream, &snapshot.slashing_double_voting_proofs);
    append_undelegations_map(&mut stream, &snapshot.undelegations);
    stream.begin_list(2);
    stream.append(&snapshot.redelegate_same_validator_history_complete);
    append_address_vec(
        &mut stream,
        &snapshot
            .redelegate_same_validator_corruption
            .iter()
            .copied()
            .collect::<Vec<_>>(),
    );
    stream.append(&snapshot.delegation_ledger_history_complete);
    stream.append(&encode_dpos_reward_graph(&snapshot.reward_reference_graph)?);
    Ok(stream.out().to_vec())
}

pub(super) fn replace_migrated_zero_snapshot_field(
    raw: &[u8],
    index: usize,
    replacement: &[u8],
) -> Vec<u8> {
    let parsed = Rlp::new(raw);
    let mut out = RlpStream::new_list(parsed.item_count().unwrap());
    for i in 0..parsed.item_count().unwrap() {
        out.append_raw(
            if i == index {
                replacement
            } else {
                parsed.at(i).unwrap().as_raw()
            },
            1,
        );
    }
    out.out().to_vec()
}

pub(super) fn shape_fixture(shape: ValidatorRowShape) -> DposSnapshot {
    let mut snapshot = sample_dpos_snapshot_with_undelegations();
    snapshot.validator_row_authority = ValidatorRowAuthority::Complete(
        snapshot.total_stakes.keys().map(|v| (*v, shape)).collect(),
    );
    snapshot
}

pub(super) fn shape_catalog(snapshot: &DposSnapshot) -> AuthenticatedNativeRawCatalog {
    canonical_concrete_precompile_storage(snapshot, true)
        .unwrap()
        .into_iter()
        .map(|(key, values)| (key, Some(values.into_iter().next().unwrap())))
        .collect()
}

pub(super) fn encode_legacy_dpos_snapshot_without_undelegations(
    snapshot: &DposSnapshot,
) -> Vec<u8> {
    let mut stream = RlpStream::new_list(20);
    append_stored_dpos_token_amount_map(&mut stream, &snapshot.total_stakes);
    append_stored_dpos_token_amount_map(&mut stream, &snapshot.commission_rewards);
    append_validator_metadata_map(&mut stream, &snapshot.validator_metadata);
    append_address_fixed_hash_map(&mut stream, &snapshot.vrf_keys);
    append_vote_count_map(&mut stream, &snapshot.vote_counts);
    stream.append(&snapshot.total_vote_count);
    append_delegations_map(&mut stream, &snapshot.delegations);
    append_stored_dpos_token_amount_map(&mut stream, &snapshot.delegator_rewards);
    match &snapshot.aspen_supply_state {
        AspenSupplyState::Unmigrated { minted_tokens } => {
            stream.append(&minted_tokens.to_snapshot_bytes());
            stream.append(&Vec::<u8>::new());
            stream.append(&0_u64);
        }
        AspenSupplyState::Migrated {
            total_supply,
            current_yield,
        } => {
            stream.append(&Vec::<u8>::new());
            stream.append(&total_supply.to_snapshot_bytes());
            stream.append(&current_yield.as_u64());
        }
    }
    append_reward_index_map(&mut stream, &snapshot.validator_reward_per_stake);
    append_nested_reward_index_map(&mut stream, &snapshot.delegation_reward_cursors);
    append_delegator_validators_map(&mut stream, &snapshot.delegator_validators);
    append_address_vec(&mut stream, &snapshot.validator_order);
    append_undelegations_v2_map(&mut stream, &snapshot.undelegations_v2);
    append_address_u64_map(&mut stream, &snapshot.undelegation_v2_last_ids);
    append_address_u64_map(&mut stream, &snapshot.slashing_jail_blocks);
    append_address_vec(&mut stream, &snapshot.slashing_jailed_validators);
    append_fixed_hash_set(&mut stream, &snapshot.slashing_double_voting_proofs);
    stream.out().to_vec()
}

pub(super) fn encode_legacy_dpos_snapshot_before_delegation_ledger(
    snapshot: &DposSnapshot,
    include_vrf_keys: bool,
) -> Vec<u8> {
    let mut stream = RlpStream::new_list(if include_vrf_keys { 6 } else { 5 });
    append_stored_dpos_token_amount_map(&mut stream, &snapshot.total_stakes);
    append_stored_dpos_token_amount_map(&mut stream, &snapshot.commission_rewards);
    append_validator_metadata_map(&mut stream, &snapshot.validator_metadata);
    if include_vrf_keys {
        append_address_fixed_hash_map(&mut stream, &snapshot.vrf_keys);
    }
    append_vote_count_map(&mut stream, &snapshot.vote_counts);
    stream.append(&snapshot.total_vote_count);
    stream.out().to_vec()
}

pub(super) fn encode_legacy_dpos_snapshot_with_delegation_ledger(
    snapshot: &DposSnapshot,
) -> Vec<u8> {
    let mut stream = RlpStream::new_list(7);
    append_stored_dpos_token_amount_map(&mut stream, &snapshot.total_stakes);
    append_stored_dpos_token_amount_map(&mut stream, &snapshot.commission_rewards);
    append_validator_metadata_map(&mut stream, &snapshot.validator_metadata);
    append_address_fixed_hash_map(&mut stream, &snapshot.vrf_keys);
    append_vote_count_map(&mut stream, &snapshot.vote_counts);
    stream.append(&snapshot.total_vote_count);
    append_delegations_map(&mut stream, &snapshot.delegations);
    stream.out().to_vec()
}

pub(super) fn encode_legacy_dpos_snapshot_with_undelegations(snapshot: &DposSnapshot) -> Vec<u8> {
    let mut stream = RlpStream::new_list(21);
    append_stored_dpos_token_amount_map(&mut stream, &snapshot.total_stakes);
    append_stored_dpos_token_amount_map(&mut stream, &snapshot.commission_rewards);
    append_validator_metadata_map(&mut stream, &snapshot.validator_metadata);
    append_address_fixed_hash_map(&mut stream, &snapshot.vrf_keys);
    append_vote_count_map(&mut stream, &snapshot.vote_counts);
    stream.append(&snapshot.total_vote_count);
    append_delegations_map(&mut stream, &snapshot.delegations);
    append_stored_dpos_token_amount_map(&mut stream, &snapshot.delegator_rewards);
    match &snapshot.aspen_supply_state {
        AspenSupplyState::Unmigrated { minted_tokens } => {
            stream.append(&minted_tokens.to_snapshot_bytes());
            stream.append(&Vec::<u8>::new());
            stream.append(&0_u64);
        }
        AspenSupplyState::Migrated {
            total_supply,
            current_yield,
        } => {
            stream.append(&Vec::<u8>::new());
            stream.append(&total_supply.to_snapshot_bytes());
            stream.append(&current_yield.as_u64());
        }
    }
    append_reward_index_map(&mut stream, &snapshot.validator_reward_per_stake);
    append_nested_reward_index_map(&mut stream, &snapshot.delegation_reward_cursors);
    append_delegator_validators_map(&mut stream, &snapshot.delegator_validators);
    append_address_vec(&mut stream, &snapshot.validator_order);
    append_undelegations_v2_map(&mut stream, &snapshot.undelegations_v2);
    append_address_u64_map(&mut stream, &snapshot.undelegation_v2_last_ids);
    append_address_u64_map(&mut stream, &snapshot.slashing_jail_blocks);
    append_address_vec(&mut stream, &snapshot.slashing_jailed_validators);
    append_fixed_hash_set(&mut stream, &snapshot.slashing_double_voting_proofs);
    append_undelegations_map(&mut stream, &snapshot.undelegations);
    stream.out().to_vec()
}

pub(super) fn encode_legacy_dpos_snapshot_before_reward_graph(snapshot: &DposSnapshot) -> Vec<u8> {
    let current = encode_dpos_snapshot_rlp(snapshot).unwrap();
    let current = Rlp::new(&current);
    let mut stream = RlpStream::new_list(23);
    for index in 0..23 {
        stream.append_raw(current.at(index).unwrap().as_raw(), 1);
    }
    stream.out().to_vec()
}

pub(super) fn sample_dpos_snapshot_with_undelegations() -> DposSnapshot {
    let delegator = [0x11u8; 20];
    let validator = [0x22u8; 20];
    let mut total_stakes = BTreeMap::new();
    total_stakes.insert(
        validator,
        StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(10_000u64)),
    );
    let mut commission_rewards = BTreeMap::new();
    commission_rewards.insert(validator, stored_amount(U256::from(250u64)));
    let mut validator_metadata = BTreeMap::new();
    validator_metadata.insert(
        validator,
        DposValidatorMetadata {
            owner: [0x33u8; 20],
            commission: 1234,
            description: b"validator".to_vec(),
            endpoint: b"endpoint".to_vec(),
            last_commission_change: 12,
        },
    );
    let mut vote_counts = BTreeMap::new();
    vote_counts.insert(validator, 7);
    let mut delegations = BTreeMap::new();
    let mut delegator_map = BTreeMap::new();
    delegator_map.insert(
        delegator,
        StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(10_000u64)),
    );
    delegations.insert(validator, delegator_map);
    let mut delegator_rewards = BTreeMap::new();
    delegator_rewards.insert(validator, stored_amount(U256::from(15u64)));
    let mut delegation_reward_cursors = BTreeMap::new();
    let mut delegator_cursor_map = BTreeMap::new();
    delegator_cursor_map.insert(
        delegator,
        StoredDposRewardIndex::from_snapshot_bytes(&u256_to_big_endian(U256::from(2u64))),
    );
    delegation_reward_cursors.insert(validator, delegator_cursor_map);
    let mut validator_reward_per_stake = BTreeMap::new();
    validator_reward_per_stake.insert(
        validator,
        StoredDposRewardIndex::from_snapshot_bytes(&u256_to_big_endian(U256::from(30_000u64))),
    );

    let mut undelegations_v2 = BTreeMap::new();
    undelegations_v2.insert(
        delegator,
        vec![DposValidatorUndelegationsV2 {
            validator,
            entries: vec![DposUndelegationV2Entry {
                id: 1,
                amount: StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(2_000u64)),
                block: 50,
            }],
        }],
    );
    let mut undelegations = BTreeMap::new();
    undelegations.insert(
        delegator,
        vec![DposUndelegation {
            validator,
            amount: StoredDposTokenAmount::canonical_u256_after_mutation(U256::from(3_000u64)),
            block: 5,
        }],
    );
    let mut undelegation_v2_last_ids = BTreeMap::new();
    undelegation_v2_last_ids.insert(delegator, 1);
    let mut slashing_jail_blocks = BTreeMap::new();
    slashing_jail_blocks.insert(validator, 99);
    let mut slashing_double_voting_proofs = BTreeSet::new();
    slashing_double_voting_proofs.insert([0x99u8; 32]);
    let mut delegator_validators = BTreeMap::new();
    delegator_validators.insert(delegator, vec![validator]);
    let validator_order = vec![validator];
    let mut vrf_keys = BTreeMap::new();
    vrf_keys.insert(validator, [0x55u8; 32]);
    let mut reward_reference_graph = DposRewardGraph::new();
    reward_reference_graph
        .bootstrap_node(
            NodeKey {
                validator,
                block: 0,
            },
            Node {
                reward_per_stake: DposRewardIndex::from(BigUint::from(2_u8)),
                count: 1,
            },
            false,
            &[delegator],
        )
        .unwrap();
    reward_reference_graph.next_block(1).unwrap();
    reward_reference_graph
        .bootstrap_node(
            NodeKey {
                validator,
                block: 1,
            },
            Node {
                reward_per_stake: DposRewardIndex::from(BigUint::from(30_000_u64)),
                count: 1,
            },
            true,
            &[],
        )
        .unwrap();

    DposSnapshot {
        total_stakes,
        commission_rewards,
        delegator_rewards,
        validator_metadata,
        vrf_keys,
        vote_counts,
        total_vote_count: 7,
        delegations,
        validator_order,
        delegator_validators,
        delegation_ledger_history_complete: true,
        delegation_reward_cursors,
        validator_reward_per_stake,
        aspen_supply_state: AspenSupplyState::Unmigrated {
            minted_tokens: StoredDposTokenAmount::from_snapshot_bytes(
                &[0x11, 0x22, 0x33],
                "test Aspen minted tokens",
            )
            .unwrap(),
        },
        retained_undelegation_counts: BTreeMap::new(),
        validator_row_authority: ValidatorRowAuthority::CompatibilityOnly,
        undelegations_v2,
        undelegations,
        undelegation_v2_last_ids,
        slashing_jail_blocks,
        slashing_jailed_validators: vec![validator],
        slashing_double_voting_proofs,
        redelegate_same_validator_history_complete: true,
        redelegate_same_validator_corruption: BTreeSet::new(),
        reward_reference_graph,
    }
}
