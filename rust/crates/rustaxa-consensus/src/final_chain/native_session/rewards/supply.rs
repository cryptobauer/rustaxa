//! Supply and deferred DPoS rows written around reward distribution.

use super::*;

impl FinalChainNativeSession<'_> {
    pub(super) fn serialize_aspen_distribution_start(
        &self,
        snapshot: &mut DposSnapshot,
        total_supply_before: DposTokenAmount,
        current_yield: AspenYield,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        let total_key = ConcreteStorageKey(concrete_storage_key(&[&[7]]));
        let total_current = trace.expectation(DPOS_CONTRACT_ADDRESS, total_key)?;
        match &snapshot.aspen_supply_state {
            AspenSupplyState::Unmigrated { minted_tokens } => {
                validate_raw_value(&total_current, &[], "Aspen total supply")?;
                trace.put(
                    DPOS_CONTRACT_ADDRESS,
                    total_key,
                    concrete_u256_bytes(total_supply_before.as_u256()),
                )?;
                let minted_key = ConcreteStorageKey(concrete_storage_key(&[&[6]]));
                let minted_current = trace.expectation(DPOS_CONTRACT_ADDRESS, minted_key)?;
                validate_raw_value(
                    &minted_current,
                    &concrete_u256_bytes(minted_tokens.as_u256()),
                    "minted rewards",
                )?;
                trace.put(DPOS_CONTRACT_ADDRESS, minted_key, Vec::new())?;
            }
            AspenSupplyState::Migrated {
                total_supply,
                current_yield: previous_yield,
            } => {
                if total_supply.amount() != total_supply_before {
                    return Err(domain(
                        "Aspen planner supply disagrees with reconstructed supply",
                    ));
                }
                validate_raw_value(
                    &total_current,
                    &concrete_u256_bytes(total_supply_before.as_u256()),
                    "Aspen total supply",
                )?;
                let yield_key = ConcreteStorageKey(concrete_storage_key(&[&[8]]));
                validate_raw_value(
                    &trace.expectation(DPOS_CONTRACT_ADDRESS, yield_key)?,
                    &concrete_rlp_u64(previous_yield.as_u64()),
                    "Aspen current yield",
                )?;
            }
        }
        let yield_key = ConcreteStorageKey(concrete_storage_key(&[&[8]]));
        if matches!(
            snapshot.aspen_supply_state,
            AspenSupplyState::Unmigrated { .. }
        ) {
            validate_raw_value(
                &trace.expectation(DPOS_CONTRACT_ADDRESS, yield_key)?,
                &[],
                "Aspen current yield",
            )?;
        }
        trace.put(
            DPOS_CONTRACT_ADDRESS,
            yield_key,
            concrete_rlp_u64(current_yield.as_u64()),
        )?;
        snapshot.aspen_supply_state = AspenSupplyState::Migrated {
            total_supply: StoredDposTokenAmount::canonical_after_mutation(total_supply_before),
            current_yield,
        };
        Ok(())
    }

    pub(super) fn serialize_aspen_distribution_end(
        &self,
        snapshot: &mut DposSnapshot,
        total_supply_before: DposTokenAmount,
        total_supply_after: DposTokenAmount,
        current_yield: AspenYield,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        let key = ConcreteStorageKey(concrete_storage_key(&[&[7]]));
        validate_raw_value(
            &trace.expectation(DPOS_CONTRACT_ADDRESS, key)?,
            &concrete_u256_bytes(total_supply_before.as_u256()),
            "Aspen total supply",
        )?;
        trace.put(
            DPOS_CONTRACT_ADDRESS,
            key,
            concrete_u256_bytes(total_supply_after.as_u256()),
        )?;
        snapshot.aspen_supply_state = AspenSupplyState::Migrated {
            total_supply: StoredDposTokenAmount::canonical_after_mutation(total_supply_after),
            current_yield,
        };
        Ok(())
    }

    pub(super) fn serialize_legacy_minted_distribution(
        &self,
        snapshot: &mut DposSnapshot,
        minted: DposTokenAmount,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        let AspenSupplyState::Unmigrated { minted_tokens } = &snapshot.aspen_supply_state else {
            return Err(domain(
                "legacy minted counter is unavailable after Aspen migration",
            ));
        };
        let before = minted_tokens.amount();
        let after = before
            .checked_add(minted)
            .ok_or_else(|| domain("Aspen minted-token counter overflow"))?;
        let key = ConcreteStorageKey(concrete_storage_key(&[&[6]]));
        validate_raw_value(
            &trace.expectation(DPOS_CONTRACT_ADDRESS, key)?,
            &concrete_u256_bytes(before.as_u256()),
            "minted rewards",
        )?;
        trace.put(
            DPOS_CONTRACT_ADDRESS,
            key,
            concrete_u256_bytes(after.as_u256()),
        )?;
        snapshot.aspen_supply_state = AspenSupplyState::Unmigrated {
            minted_tokens: StoredDposTokenAmount::canonical_after_mutation(after),
        };
        Ok(())
    }

    pub(super) fn validate_deferred_origins(
        &self,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        let vote_key = ConcreteStorageKey(concrete_storage_key(&[&[4]]));
        // Go leaves this scalar absent when genesis registers no validators.
        // Later zero values still require their normal committed encoding.
        let empty_genesis = self.pending_period.as_u64() == 1
            && self.period_start_total_vote_count == 0
            && match &self.captured_rewards_parent {
                Some(parent) => parent.validator_order.is_empty(),
                None => self
                    .final_chain
                    .dpos_snapshot_at_finalized_block(FinalChainBlockNumber::GENESIS)
                    .map_err(custody::map_kernel_error)?
                    .validator_order
                    .is_empty(),
            };
        validate_raw_value(
            &trace.expectation(DPOS_CONTRACT_ADDRESS, vote_key)?,
            &if empty_genesis {
                Vec::new()
            } else {
                concrete_compact_u64(self.period_start_total_vote_count)
            },
            "eligible vote count",
        )?;
        let amount_key = ConcreteStorageKey(concrete_storage_key(&[&[5]]));
        validate_raw_value(
            &trace.expectation(DPOS_CONTRACT_ADDRESS, amount_key)?,
            &concrete_u256_bytes(self.period_start_amount_delegated),
            "amount delegated",
        )
    }

    pub(super) fn serialize_deferred_end_block(
        &self,
        snapshot: &DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        if snapshot.total_vote_count != self.period_start_total_vote_count {
            trace.put(
                DPOS_CONTRACT_ADDRESS,
                ConcreteStorageKey(concrete_storage_key(&[&[4]])),
                concrete_compact_u64(snapshot.total_vote_count),
            )?;
        }
        let amount = total_staked_amount(snapshot)
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        if amount != self.period_start_amount_delegated {
            trace.put(
                DPOS_CONTRACT_ADDRESS,
                ConcreteStorageKey(concrete_storage_key(&[&[5]])),
                concrete_u256_bytes(amount),
            )?;
        }
        Ok(())
    }
}
