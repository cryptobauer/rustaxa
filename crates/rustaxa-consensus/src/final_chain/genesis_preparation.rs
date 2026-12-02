//! Validates configured allocation, validator stake, and the genesis snapshot.

use super::*;

impl FinalChain {
    #[allow(
        clippy::too_many_arguments,
        reason = "Genesis preparation uses independent fork settings, genesis data, and the expected root."
    )]
    pub(super) fn prepare_genesis(
        block_gas_limit: FinalChainGas,
        genesis_timestamp: u64,
        genesis_state_root: ethereum_types::H256,
        enforce_genesis_state_root: bool,
        genesis_accounts: Vec<GenesisAccount>,
        genesis_validators: Vec<GenesisValidator>,
        genesis_dpos_config: &GenesisDposConfig,
        rewards_config: FinalChainRewardsConfig,
        ficus_activation_period: FinalChainBlockNumber,
        legacy_empty_self_delegation: bool,
    ) -> Result<PreparedFinalChainGenesis> {
        let mut rewards_config = rewards_config;
        let genesis_accounts: HashMap<[u8; 20], Account> = genesis_accounts
            .into_iter()
            .map(|account| {
                (
                    account.address,
                    Account {
                        nonce: FinalChainNonce::zero(),
                        balance: account.balance,
                        storage_root_hash: [0; 32],
                        code_hash: [0; 32],
                        code_size: 0,
                    },
                )
            })
            .collect();
        let native_configuration_input =
            crate::execution_configuration::NativeConfigurationInput::capture(
                block_gas_limit,
                genesis_timestamp,
                genesis_state_root,
                enforce_genesis_state_root,
                ficus_activation_period,
                &genesis_accounts,
                &genesis_validators,
                genesis_dpos_config,
                rewards_config.genesis_balance_sum,
            );
        let mut genesis_accounts = genesis_accounts;
        let genesis_validator_order = genesis_validators
            .iter()
            .map(|validator| validator.address)
            .collect::<Vec<_>>();
        let genesis_vrf_keys = genesis_validators
            .into_iter()
            .map(|validator| {
                let metadata = DposValidatorMetadata::from(&validator);
                if validator.total_stake.len() > 32 {
                    anyhow::bail!("genesis DPoS validator stake encoding exceeds 32 bytes");
                }
                let vote_count = dpos_vote_count(
                    &validator.total_stake,
                    genesis_dpos_config.eligibility_balance_threshold,
                    genesis_dpos_config.vote_eligibility_balance_step,
                    genesis_dpos_config.validator_maximum_stake,
                )?;
                let total_stake = StoredDposTokenAmount::from_snapshot_bytes(
                    &validator.total_stake,
                    "genesis total stake",
                )?;
                let delegations = validator
                    .delegations
                    .into_iter()
                    .map(|(delegator, amount)| {
                        Ok((
                            delegator,
                            StoredDposTokenAmount::from_snapshot_bytes(
                                &amount,
                                "genesis delegation principal",
                            )?,
                        ))
                    })
                    .collect::<Result<Vec<_>>>()?;
                Ok((
                    validator.address,
                    validator.vrf_key,
                    vote_count,
                    total_stake,
                    metadata,
                    delegations,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let genesis_dpos_total_stakes = genesis_vrf_keys
            .iter()
            .map(|(address, _, _, stake, _, _)| (*address, stake.clone()))
            .collect::<BTreeMap<_, _>>();
        let genesis_dpos_validator_metadata = genesis_vrf_keys
            .iter()
            .map(|(address, _, _, _, metadata, _)| (*address, metadata.clone()))
            .collect::<BTreeMap<_, _>>();
        let genesis_dpos_vote_counts = genesis_vrf_keys
            .iter()
            .map(|(address, _, vote_count, _, _, _)| (*address, *vote_count))
            .collect::<BTreeMap<_, _>>();
        let genesis_dpos_delegations = genesis_vrf_keys
            .iter()
            .map(|(address, _, _, stake, _, delegations)| {
                let mut validator_delegations = BTreeMap::new();
                if delegations.is_empty()
                    && (legacy_empty_self_delegation || !stake.as_u256().is_zero())
                {
                    validator_delegations.insert(*address, stake.clone());
                } else {
                    for (delegator, amount) in delegations {
                        validator_delegations.insert(*delegator, amount.clone());
                    }
                }
                (*address, validator_delegations)
            })
            .collect::<BTreeMap<_, _>>();
        let genesis_dpos_delegation_reward_cursors = genesis_dpos_delegations
            .iter()
            .map(|(validator, delegations)| {
                (
                    *validator,
                    delegations
                        .keys()
                        .map(|delegator| (*delegator, StoredDposRewardIndex::default()))
                        .collect::<BTreeMap<_, _>>(),
                )
            })
            .collect::<BTreeMap<_, _>>();
        let mut reward_reference_graph = DposRewardGraph::new();
        for validator in genesis_dpos_total_stakes.keys() {
            let delegators = genesis_dpos_delegations
                .get(validator)
                .map(|delegations| delegations.keys().copied().collect::<Vec<_>>())
                .unwrap_or_default();
            reward_reference_graph.bootstrap_node(
                NodeKey {
                    validator: *validator,
                    block: FinalChainBlockNumber::GENESIS.as_u64(),
                },
                Node {
                    reward_per_stake: DposRewardIndex::zero(),
                    count: u32::try_from(delegators.len().checked_add(1).ok_or_else(|| {
                        anyhow::anyhow!("genesis reward reference graph count overflow")
                    })?)?,
                },
                true,
                &delegators,
            )?;
        }
        let genesis_dpos_delegator_validators = delegator_validators_from_delegations_with_order(
            &genesis_dpos_delegations,
            &genesis_validator_order,
        );
        let genesis_dpos_total_vote_count =
            genesis_vrf_keys
                .iter()
                .try_fold(0u64, |total, (_, _, vote_count, _, _, _)| {
                    total
                        .checked_add(*vote_count)
                        .ok_or_else(|| anyhow::anyhow!("genesis DPoS total vote count overflow"))
                })?;
        let genesis_vrf_keys: HashMap<[u8; 20], [u8; 32]> = genesis_vrf_keys
            .into_iter()
            .map(|(address, vrf_key, _, _, _, _)| (address, vrf_key))
            .collect();

        let genesis_dpos_delegated_stakes_sum =
            genesis_dpos_total_stakes
                .iter()
                .try_fold(U256::zero(), |total, (_, stake)| {
                    total
                        .checked_add(stake.amount().as_u256())
                        .ok_or_else(|| anyhow::anyhow!("genesis DPoS contract balance overflow"))
                })?;
        let dpos_contract_balance = genesis_accounts
            .remove(&DPOS_CONTRACT_ADDRESS)
            .map(|account| *account.balance.as_u256())
            .unwrap_or_default()
            .checked_add(genesis_dpos_delegated_stakes_sum)
            .ok_or_else(|| anyhow::anyhow!("genesis DPoS contract balance overflow"))?;
        genesis_accounts.insert(
            DPOS_CONTRACT_ADDRESS,
            Account {
                nonce: FinalChainNonce::from_u64(1),
                balance: rustaxa_types::FinalChainAccountBalance::new_account(
                    dpos_contract_balance,
                ),
                storage_root_hash: [0; 32],
                code_hash: [0; 32],
                code_size: 0,
            },
        );

        let genesis_account_balance_sum = genesis_accounts
            .values()
            .try_fold(U256::zero(), |total, account| {
                total.checked_add(*account.balance.as_u256())
            });
        if rewards_config.genesis_balance_sum.is_none() {
            if let Some(genesis_account_balance_sum) = genesis_account_balance_sum {
                rewards_config.genesis_balance_sum =
                    Some(DposTokenAmount::from(genesis_account_balance_sum));
            } else {
                anyhow::ensure!(
                    rewards_config.aspen_part_two_period == FinalChainBlockNumber::MAX,
                    "genesis account balance sum overflow"
                );
            }
        }
        if rewards_config.aspen_part_two_period != FinalChainBlockNumber::MAX {
            anyhow::ensure!(
                rewards_config.aspen_part_two_period >= rewards_config.aspen_part_one_period,
                "FINAL_CHAIN_DPOS_ASPEN_PART_TWO_BEFORE_PART_ONE"
            );
            let configured_initial_supply = rewards_config
                .genesis_balance_sum
                .ok_or_else(|| anyhow::anyhow!("Aspen genesis balance sum is unavailable"))?
                .checked_add(rewards_config.aspen_generated_rewards)
                .ok_or_else(|| anyhow::anyhow!("Aspen configured initial supply overflow"))?;
            anyhow::ensure!(
                configured_initial_supply.as_u256() <= rewards_config.aspen_max_supply.as_u256(),
                "FINAL_CHAIN_DPOS_ASPEN_CONFIGURED_SUPPLY_EXCEEDS_MAXIMUM"
            );
        }

        let dag_vdf_sortition_max_vote_count =
            dpos_vdf_sortition_max_vote_count(genesis_dpos_config)?;
        let native_configuration_seed = native_configuration_input.finish(&rewards_config);
        let mut genesis_dpos_snapshot = DposSnapshot {
            total_stakes: genesis_dpos_total_stakes,
            commission_rewards: BTreeMap::new(),
            delegator_rewards: BTreeMap::new(),
            validator_metadata: genesis_dpos_validator_metadata,
            vrf_keys: genesis_vrf_keys
                .iter()
                .map(|(address, vrf_key)| (*address, *vrf_key))
                .collect(),
            vote_counts: genesis_dpos_vote_counts,
            total_vote_count: genesis_dpos_total_vote_count,
            delegations: genesis_dpos_delegations,
            validator_order: genesis_validator_order,
            delegator_validators: genesis_dpos_delegator_validators,
            delegation_ledger_history_complete: true,
            delegation_reward_cursors: genesis_dpos_delegation_reward_cursors,
            validator_reward_per_stake: BTreeMap::new(),
            aspen_supply_state: AspenSupplyState::default(),
            retained_undelegation_counts: BTreeMap::new(),
            validator_row_authority: ValidatorRowAuthority::CompatibilityOnly,
            undelegations_v2: BTreeMap::new(),
            undelegations: BTreeMap::new(),
            undelegation_v2_last_ids: BTreeMap::new(),
            slashing_jail_blocks: BTreeMap::new(),
            slashing_jailed_validators: Vec::new(),
            slashing_double_voting_proofs: BTreeSet::new(),
            reward_reference_graph,
            redelegate_same_validator_history_complete: true,
            redelegate_same_validator_corruption: BTreeSet::new(),
        };
        if rewards_config.aspen_part_two_period.is_genesis() {
            let supply =
                Self::initial_aspen_part_two_supply(&rewards_config, &genesis_dpos_snapshot)?;
            genesis_dpos_snapshot.aspen_supply_state = AspenSupplyState::Migrated {
                total_supply: StoredDposTokenAmount::canonical_after_mutation(supply),
                current_yield: Self::aspen_genesis_yield(&rewards_config, supply),
            };
        }
        Ok(PreparedFinalChainGenesis {
            native_configuration_seed,
            genesis_accounts,
            genesis_vrf_keys,
            genesis_dpos_snapshot,
            rewards_config,
            dag_vdf_sortition_max_vote_count,
        })
    }
}
