//! Validate and install one synthetic fixture coordinate.

use super::*;

impl FinalChain {
    pub(super) fn initialize_synthetic_fixture_snapshot_inner(
        &self,
        owner: &rustaxa_storage::ConcreteStateLifecycle,
        present_accounts: &[[u8; 20]],
        present_native_slots: &[ConcreteStorageSlot],
        pending_facts: Vec<FinalizedRewardsPeriodFact>,
        donor: Option<&FinalChainSyntheticDonor>,
    ) -> Result<(), anyhow::Error> {
        let observation = owner.observation()?;
        let provenance =
            rustaxa_types::codec::rlp::concrete_lifecycle::decode_concrete_state_provenance(
                &observation.provenance_rlp,
            )
            .map_err(|error| anyhow::anyhow!(error))?;
        anyhow::ensure!(
            observation.pending_marker_rlp.is_empty()
                && provenance.plan_hash == [0; 32]
                && provenance.projection_hash == [0; 32]
                && provenance.transactions_hash == [0; 32]
                && provenance.rewards_hash == [0; 32],
            "SYNTHETIC_SEED_CONCRETE_ALREADY_EXECUTED"
        );
        let reader = owner.prior_reader();
        let identity = reader.identity();
        let head = self.last_block_number_typed()?;
        anyhow::ensure!(!identity.period.is_genesis(), "SYNTHETIC_SEED_ZERO_PERIOD");
        anyhow::ensure!(
            head.is_genesis() || head.checked_next() == Some(identity.period),
            "SYNTHETIC_SEED_CHRONOLOGY"
        );
        anyhow::ensure!(
            self.storage
                .final_chain()
                .external_evm_pending_publication_raw()?
                .is_none(),
            "SYNTHETIC_SEED_ALREADY_EXECUTING"
        );
        self.verify_or_initialize_concrete_state_pairing(observation.identity)?;
        let accounts_set = present_accounts.iter().copied().collect::<BTreeSet<_>>();
        let slots_set = present_native_slots
            .iter()
            .copied()
            .collect::<BTreeSet<_>>();
        anyhow::ensure!(
            accounts_set.len() == present_accounts.len()
                && slots_set.len() == present_native_slots.len(),
            "SYNTHETIC_SEED_DUPLICATE_IDENTITY"
        );
        if let Some(donor) = donor {
            anyhow::ensure!(
                donor.policy == self.synthetic_donor_policy()
                    && donor.source.period < identity.period
                    && donor.source.state_root == identity.state_root
                    && self.synthetic_donor_era(donor.source.period.as_u64())
                        == self.synthetic_donor_era(identity.period.as_u64()),
                "SYNTHETIC_DONOR_POLICY_ERA_OR_ROOT"
            );
            anyhow::ensure!(
                accounts_set == donor.present_accounts,
                "SYNTHETIC_DONOR_TARGET_ACCOUNT_INVENTORY"
            );
            anyhow::ensure!(
                slots_set
                    == donor
                        .raw
                        .iter()
                        .filter_map(|(slot, value)| value.as_ref().map(|_| *slot))
                        .collect::<BTreeSet<_>>(),
                "SYNTHETIC_DONOR_TARGET_SLOT_INVENTORY"
            );
            let target_created =
                rustaxa_types::codec::rlp::concrete_lifecycle::decode_concrete_storage_catalog(
                    &observation.catalog_rlp,
                )?
                .into_iter()
                .collect::<BTreeSet<_>>();
            for (slot, expected) in &donor.raw {
                let actual = match reader.storage(slot.address, ConcreteStorageKey(slot.key)) {
                    Ok(ConcreteRead::Present(value)) if !value.is_empty() => Some(value),
                    Ok(
                        ConcreteRead::Absent | ConcreteRead::Tombstone | ConcreteRead::Present(_),
                    ) => None,
                    Err(
                        error
                        @ rustaxa_types::concrete_state::ConcreteReadError::HistoryUnavailable(
                            _,
                        ),
                    ) => {
                        // Every token None has a real source NonMember proof.
                        // The independently computed equal root transfers that
                        // logical proof, only to this never-executed initializer
                        // and a key outside its complete creation inventory.
                        anyhow::ensure!(
                            expected.is_none()
                                && !target_created.contains(slot)
                                && !slots_set.contains(slot),
                            "SYNTHETIC_TARGET_HISTORY_UNAVAILABLE:{error:?}"
                        );
                        None
                    }
                    Err(error) => return Err(error.into()),
                };
                anyhow::ensure!(&actual == expected, "SYNTHETIC_DONOR_TARGET_RAW_MISMATCH");
            }
        }
        let mut snapshot = if let Some(donor) = donor {
            let mut snapshot = donor.snapshot.clone();
            let before = canonical_concrete_precompile_storage(
                &snapshot,
                identity.period >= self.rewards_config.magnolia_period,
            )?;
            self.advance_reward_reference_graph_block(&mut snapshot, identity.period)?;
            anyhow::ensure!(
                before
                    == canonical_concrete_precompile_storage(
                        &snapshot,
                        identity.period >= self.rewards_config.magnolia_period
                    )?,
                "SYNTHETIC_DONOR_GRAPH_CHANGED_DURABLE_ROWS"
            );
            snapshot
        } else {
            let mut scaffold =
                self.dpos_snapshot_at_finalized_block(FinalChainBlockNumber::GENESIS)?;
            // This new imported identity is not the owned block0 creation.
            // Its complete root/catalog, not constructor genesis policy, must
            // establish shapes. The published genesis snapshot is unchanged.
            anyhow::ensure!(
                scaffold.retained_undelegation_counts.is_empty(),
                "SYNTHETIC_SEED_SCAFFOLD_COUNTER_AUTHORITY"
            );
            scaffold.validator_row_authority = ValidatorRowAuthority::CompatibilityOnly;
            scaffold
        };
        let donor_supply = snapshot.aspen_supply_state.clone();
        let present = |key: u8| {
            slots_set.contains(&ConcreteStorageSlot {
                address: DPOS_CONTRACT_ADDRESS,
                key: concrete_storage_key(&[&[key]]),
            })
        };
        let read = |key: u8| -> Result<Vec<u8>, anyhow::Error> {
            match reader.storage(
                DPOS_CONTRACT_ADDRESS,
                ConcreteStorageKey(concrete_storage_key(&[&[key]])),
            )? {
                ConcreteRead::Present(value) => Ok(value),
                _ => anyhow::bail!("SYNTHETIC_SEED_NATIVE_ROW_MISSING:{key}"),
            }
        };
        if present(7) {
            anyhow::ensure!(present(8) && !present(6), "SYNTHETIC_SEED_SUPPLY_SHAPE");
            let raw_supply = read(7)?;
            anyhow::ensure!(
                !raw_supply.is_empty() && raw_supply.len() <= 32 && raw_supply[0] != 0,
                "SYNTHETIC_SEED_SUPPLY_WIDTH"
            );
            let supply = U256::from_big_endian(&raw_supply);
            let current_yield: u64 = Rlp::new(&read(8)?).as_val()?;
            snapshot.aspen_supply_state = AspenSupplyState::Migrated {
                total_supply: StoredDposTokenAmount::canonical_u256_after_mutation(supply),
                current_yield: AspenYield(current_yield),
            };
        } else {
            anyhow::ensure!(!present(8), "SYNTHETIC_SEED_YIELD_WITHOUT_SUPPLY");
            let minted = if present(6) {
                let raw = read(6)?;
                anyhow::ensure!(
                    !raw.is_empty() && raw.len() <= 32 && raw[0] != 0,
                    "SYNTHETIC_SEED_MINTED_WIDTH"
                );
                U256::from_big_endian(&raw)
            } else {
                U256::zero()
            };
            snapshot.aspen_supply_state = AspenSupplyState::Unmigrated {
                minted_tokens: StoredDposTokenAmount::canonical_u256_after_mutation(minted),
            };
        }
        if donor.is_some() {
            anyhow::ensure!(
                snapshot.aspen_supply_state == donor_supply,
                "SYNTHETIC_DONOR_SUPPLY_CHANGED"
            );
        }
        self.validate_aspen_supply_state(identity.period, &snapshot.aspen_supply_state)?;
        // Bind from the actual complete root catalog, never the caller's sparse
        // expected rows. All changes stay on this unpublished clone until every
        // native/account/catalog check below has succeeded.
        let mut bound_rows = donor
            .map(|token| {
                token
                    .raw
                    .iter()
                    .map(|(slot, value)| ((slot.address, slot.key), value.clone()))
                    .collect::<BTreeMap<_, _>>()
            })
            .unwrap_or_default();
        for slot in rustaxa_types::codec::rlp::concrete_lifecycle::decode_concrete_storage_catalog(
            &observation.catalog_rlp,
        )? {
            if slot.address != DPOS_CONTRACT_ADDRESS && slot.address != SLASHING_CONTRACT_ADDRESS {
                continue;
            }
            let value = match reader.storage(slot.address, ConcreteStorageKey(slot.key)) {
                Ok(ConcreteRead::Present(value)) if !value.is_empty() => Some(value),
                Ok(ConcreteRead::Absent | ConcreteRead::Tombstone | ConcreteRead::Present(_)) => {
                    None
                }
                Err(
                    error @ rustaxa_types::concrete_state::ConcreteReadError::HistoryUnavailable(_),
                ) => {
                    anyhow::ensure!(
                        donor.is_some_and(|token| token.raw.get(&slot) == Some(&None)),
                        "SYNTHETIC_SEED_CATALOG_HISTORY_UNAVAILABLE:{error:?}"
                    );
                    None
                }
                Err(error) => return Err(error.into()),
            };
            bound_rows.insert((slot.address, slot.key), value);
        }
        let authenticated_present = bound_rows
            .iter()
            .filter_map(|((address, key), value)| {
                value.as_ref().map(|_| ConcreteStorageSlot {
                    address: *address,
                    key: *key,
                })
            })
            .collect::<BTreeSet<_>>();
        anyhow::ensure!(
            authenticated_present == slots_set,
            "SYNTHETIC_SEED_FULL_NATIVE_CATALOG_MISMATCH"
        );
        snapshot = stage_validator_rows_from_authenticated_catalog(
            &snapshot,
            &bound_rows,
            identity.period >= self.rewards_config.magnolia_period,
        )?;
        let canonical = canonical_concrete_precompile_storage(
            &snapshot,
            identity.period >= self.rewards_config.magnolia_period,
        )?;
        for slot in &slots_set {
            anyhow::ensure!(
                slot.address == DPOS_CONTRACT_ADDRESS || slot.address == SLASHING_CONTRACT_ADDRESS,
                "SYNTHETIC_SEED_NON_NATIVE_SLOT"
            );
            let ConcreteRead::Present(value) =
                reader.storage(slot.address, ConcreteStorageKey(slot.key))?
            else {
                anyhow::bail!("SYNTHETIC_SEED_KNOWN_ROW_MISSING");
            };
            let semantic = canonical
                .get(&(slot.address, slot.key))
                .is_some_and(|allowed| allowed.contains(&value));
            let donor_extra = !canonical.contains_key(&(slot.address, slot.key))
                && donor.is_some_and(|donor| donor.raw.get(slot) == Some(&Some(value.clone())));
            anyhow::ensure!(
                semantic || donor_extra,
                "SYNTHETIC_SEED_NATIVE_SNAPSHOT_MISMATCH:{:?}:{:?}",
                slot.address,
                slot.key
            );
            if let Some(donor) = donor {
                anyhow::ensure!(
                    donor.raw.get(slot) == Some(&Some(value)),
                    "SYNTHETIC_DONOR_UNDECLARED_TARGET_ROW"
                );
            }
        }
        for ((address, key), values) in &canonical {
            if !slots_set.contains(&ConcreteStorageSlot {
                address: *address,
                key: *key,
            }) {
                let mut jail_list_key = [0; 32];
                jail_list_key[31] = 2;
                // Go's fresh slashing reader has an empty list before any proof
                // creates this row. The complete seed inventory authenticates
                // that precise absence; it is not a reader-error fallback.
                let fresh_empty_jail_list = *address == SLASHING_CONTRACT_ADDRESS
                    && *key == jail_list_key
                    && snapshot.slashing_jailed_validators.is_empty()
                    && values.contains(&vec![0xc0]);
                anyhow::ensure!(
                    values.iter().any(Vec::is_empty) || fresh_empty_jail_list,
                    "SYNTHETIC_SEED_INCOMPLETE_NATIVE_INVENTORY:{key:?}"
                );
            }
        }
        let mut accounts = HashMap::new();
        for address in accounts_set {
            let ConcreteRead::Present(record) = reader.account(address)? else {
                anyhow::bail!("SYNTHETIC_SEED_ACCOUNT_MISSING");
            };
            if let Some(hash) = record.account.code_hash {
                let ConcreteRead::Present(code) = reader.code(hash)? else {
                    anyhow::bail!("SYNTHETIC_SEED_CODE_MISSING")
                };
                anyhow::ensure!(
                    code.len() as u64 == record.account.code_size
                        && concrete_storage_key(&[&code]) == hash,
                    "SYNTHETIC_SEED_CODE_IDENTITY"
                );
            }
            accounts.insert(
                address,
                Account {
                    nonce: record.account.nonce,
                    balance: rustaxa_types::FinalChainAccountBalance::from_snapshot_bytes(
                        &record
                            .account
                            .balance
                            .value()
                            .to_bytes_be()
                            .into_iter()
                            .skip_while(|byte| *byte == 0)
                            .collect::<Vec<_>>(),
                    )?,
                    storage_root_hash: record.account.storage_root.unwrap_or_default(),
                    code_hash: record.account.code_hash.unwrap_or_default(),
                    code_size: record.account.code_size,
                },
            );
        }
        let freq = rewards_distribution_frequency(
            &self.rewards_config.rewards_distribution_frequency,
            identity.period,
        );
        let p = identity.period.as_u64();
        let rule_start = self
            .rewards_config
            .rewards_distribution_frequency
            .iter()
            .filter(|(from, _)| *from <= identity.period)
            .map(|(from, _)| from.as_u64())
            .max()
            .unwrap_or(0);
        let expected = if freq > 1 && !p.is_multiple_of(u64::from(freq)) {
            (rule_start.max(p - p % u64::from(freq) + 1)..=p).collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        anyhow::ensure!(
            pending_facts
                .iter()
                .map(|fact| fact.period)
                .collect::<Vec<_>>()
                == expected,
            "SYNTHETIC_SEED_PENDING_REWARD_INTERVAL"
        );
        let mut runtime = RewardsStatsRuntime::new(
            RewardsStatsConfig {
                committee_size: self.rewards_config.committee_size,
                magnolia_period: self.rewards_config.magnolia_period.as_u64(),
                aspen_part_one_period: self.rewards_config.aspen_part_one_period.as_u64(),
            },
            self.rewards_config
                .rewards_distribution_frequency
                .iter()
                .map(|(from, frequency)| RewardsFrequencyRule {
                    from_period: from.as_u64(),
                    frequency: *frequency,
                })
                .collect(),
            Vec::new(),
        )?;
        for fact in pending_facts {
            let plan = runtime.process_period(fact);
            anyhow::ensure!(
                plan.status == RewardsStatsStatus::Applied
                    && plan.cache_current_period
                    && plan.distribution_stats.is_empty(),
                "SYNTHETIC_SEED_INVALID_PENDING_REWARD_FACT"
            );
        }
        for row in runtime.cached_stats_rlp() {
            self.storage
                .metadata()
                .write_block_rewards_stats(row.period, &row.data)?;
        }
        let parent_hash = if head.is_genesis() {
            H256::zero()
        } else {
            H256::from_slice(
                &self
                    .storage
                    .final_chain()
                    .block_hash_by_number(head.as_u64())?
                    .ok_or_else(|| anyhow::anyhow!("SYNTHETIC_SEED_PARENT_HEADER_MISSING"))?,
            )
        };
        let header = StoredFinalChainBlockHeader {
            parent_hash,
            state_root: H256(identity.state_root),
            transactions_root: empty_trie_root(),
            receipts_root: empty_trie_root(),
            log_bloom: rustaxa_types::FinalChainLogBloom::ZERO,
            gas_used: rustaxa_types::FinalChainGas::ZERO,
            total_reward: DposTokenAmount::zero(),
        };
        let raw = StoredBlockHeaderRlpOwned::from(&header);
        let hash = H256(concrete_storage_key(&[raw.as_bytes()]));
        self.storage
            .final_chain()
            .write_block_header_with_snapshots(
                p,
                hash,
                raw.as_bytes(),
                &[0xc0],
                Some(&encode_dpos_snapshot_rlp(&snapshot)?),
                Some(&encode_account_snapshot_rlp(&accounts)),
            )?;
        self.insert_dpos_snapshot(identity.period, snapshot)?;
        self.insert_account_snapshot(identity.period, accounts)?;
        self.install_rewards_stats_runtime_snapshot(identity.period, runtime)?;
        *self
            .reward_scheduler_runtime
            .lock()
            .map_err(|_| anyhow::anyhow!("synthetic seed scheduler lock"))? =
            reward_scheduler::FinalChainRewardSchedulerRuntime::new(identity.period);
        Ok(())
    }
}
