//! Encodes the canonical versioned DPoS snapshot format.

use super::*;

pub(super) fn encode_dpos_snapshot_rlp(snapshot: &DposSnapshot) -> Result<Vec<u8>, anyhow::Error> {
    validate_dpos_principal_ledger(snapshot)?;
    validate_retained_undelegation_counts(snapshot)?;
    validate_validator_row_authority(snapshot)?;
    let mut stream = rlp::RlpStream::new_list(
        if matches!(
            snapshot.validator_row_authority,
            ValidatorRowAuthority::Complete(_)
        ) {
            26
        } else if snapshot.retained_undelegation_counts.is_empty() {
            24
        } else {
            25
        },
    );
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
            if total_supply.is_zero() {
                // Schema26 reserves this previously rejected blob for explicit
                // migrated canonical zero. Native storage keeps its empty zero.
                anyhow::ensure!(
                    matches!(
                        snapshot.validator_row_authority,
                        ValidatorRowAuthority::Complete(_)
                    ) && total_supply.to_snapshot_bytes().is_empty()
                        && current_yield.as_u64() == 0,
                    "FINAL_CHAIN_DPOS_ASPEN_ZERO_SUPPLY_PERSISTENCE_AUTHORITY"
                );
                stream.append(&vec![0_u8; 32]);
            } else {
                stream.append(&total_supply.to_snapshot_bytes());
            }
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
    if matches!(
        snapshot.validator_row_authority,
        ValidatorRowAuthority::Complete(_)
    ) || !snapshot.retained_undelegation_counts.is_empty()
    {
        stream.begin_list(snapshot.retained_undelegation_counts.len());
        for (address, count) in &snapshot.retained_undelegation_counts {
            stream
                .begin_list(2)
                .append(&address.as_slice())
                .append(&count.0);
        }
    }
    if let ValidatorRowAuthority::Complete(rows) = &snapshot.validator_row_authority {
        stream.begin_list(3).append(&1_u8).append(&true);
        stream.begin_list(rows.len());
        for (address, shape) in rows {
            stream
                .begin_list(2)
                .append(&address.as_slice())
                .append(&match shape {
                    ValidatorRowShape::LegacyV1 => 0_u8,
                    ValidatorRowShape::Extended => 1_u8,
                });
        }
    }
    Ok(stream.out().to_vec())
}
