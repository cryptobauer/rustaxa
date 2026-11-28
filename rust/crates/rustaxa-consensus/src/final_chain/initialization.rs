//! Constructs a FinalChain owner and opens or initializes its persisted state.

use super::*;

impl FinalChain {
    pub fn new(
        storage: Arc<Storage>,
        block_gas_limit: FinalChainGas,
        genesis_timestamp: u64,
        genesis_accounts: Vec<GenesisAccount>,
        genesis_validators: Vec<GenesisValidator>,
        genesis_dpos_config: GenesisDposConfig,
    ) -> Result<Self> {
        Self::new_with_rewards_config(
            storage,
            block_gas_limit,
            genesis_timestamp,
            genesis_accounts,
            genesis_validators,
            genesis_dpos_config,
            FinalChainRewardsConfig::default(),
        )
    }

    /// Constructs the Rust FinalChain state from effective genesis accounts and validators.
    ///
    /// `genesis_accounts` must already reflect the balances left after genesis
    /// delegations were debited by the caller. The constructor credits each
    /// validator's `total_stake` once to the DPoS precompile account, preserves
    /// any explicitly configured precompile balance, and initializes its nonce
    /// to the legacy genesis value of one. Arithmetic overflow is rejected.
    /// Persisted account snapshots replace this derived map during restart, so
    /// the genesis escrow is not credited a second time.
    pub fn new_with_rewards_config(
        storage: Arc<Storage>,
        block_gas_limit: FinalChainGas,
        genesis_timestamp: u64,
        genesis_accounts: Vec<GenesisAccount>,
        genesis_validators: Vec<GenesisValidator>,
        genesis_dpos_config: GenesisDposConfig,
        rewards_config: FinalChainRewardsConfig,
    ) -> Result<Self> {
        Self::new_with_rewards_config_and_ficus_activation(
            storage,
            block_gas_limit,
            genesis_timestamp,
            crate::FinalChainGenesisAllocation {
                accounts: genesis_accounts,
                validators: genesis_validators,
            },
            genesis_dpos_config,
            rewards_config,
            FinalChainBlockNumber::MAX,
        )
    }

    /// Constructs FinalChain with explicit Ficus native-DPoS activation.
    ///
    /// Inputs match [`Self::new_with_rewards_config`], with accounts and
    /// validators grouped in `allocation`. The inclusive `ficus_activation_period`
    /// governs only the bounded native DPoS
    /// serialization predicate; `FinalChainBlockNumber::MAX` disables it.
    pub fn new_with_rewards_config_and_ficus_activation(
        storage: Arc<Storage>,
        block_gas_limit: FinalChainGas,
        genesis_timestamp: u64,
        allocation: FinalChainGenesisAllocation,
        genesis_dpos_config: GenesisDposConfig,
        rewards_config: FinalChainRewardsConfig,
        ficus_activation_period: FinalChainBlockNumber,
    ) -> Result<Self> {
        let FinalChainGenesisAllocation {
            accounts: genesis_accounts,
            validators: genesis_validators,
        } = allocation;

        Self::new_with_genesis_state_root_and_ficus_activation(
            storage,
            block_gas_limit,
            genesis_timestamp,
            synthetic_state_root(0),
            false,
            genesis_accounts,
            genesis_validators,
            genesis_dpos_config,
            rewards_config,
            ficus_activation_period,
        )
    }

    /// Constructs FinalChain with the concrete StateAPI root for period zero.
    ///
    /// Production bootstrap uses this constructor so the genesis header and
    /// every later finalized header share one concrete-root policy. The root is
    /// verified against an existing genesis header and is never rewritten.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_genesis_state_root(
        storage: Arc<Storage>,
        block_gas_limit: FinalChainGas,
        genesis_timestamp: u64,
        genesis_state_root: ethereum_types::H256,
        enforce_genesis_state_root: bool,
        genesis_accounts: Vec<GenesisAccount>,
        genesis_validators: Vec<GenesisValidator>,
        genesis_dpos_config: GenesisDposConfig,
        rewards_config: FinalChainRewardsConfig,
    ) -> Result<Self> {
        Self::new_with_genesis_state_root_and_ficus_activation(
            storage,
            block_gas_limit,
            genesis_timestamp,
            genesis_state_root,
            enforce_genesis_state_root,
            genesis_accounts,
            genesis_validators,
            genesis_dpos_config,
            rewards_config,
            FinalChainBlockNumber::MAX,
        )
    }

    /// Prepares immutable native configuration without storage or execution authority.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_native_execution_configuration(
        block_gas_limit: FinalChainGas,
        genesis_timestamp: u64,
        genesis_state_root: ethereum_types::H256,
        enforce_genesis_state_root: bool,
        genesis_accounts: Vec<GenesisAccount>,
        genesis_validators: Vec<GenesisValidator>,
        genesis_dpos_config: &GenesisDposConfig,
        rewards_config: FinalChainRewardsConfig,
        ficus_activation_period: FinalChainBlockNumber,
    ) -> Result<crate::execution_configuration::NativeConfigurationSeed> {
        Ok(Self::prepare_genesis(
            block_gas_limit,
            genesis_timestamp,
            genesis_state_root,
            enforce_genesis_state_root,
            genesis_accounts,
            genesis_validators,
            genesis_dpos_config,
            rewards_config,
            ficus_activation_period,
        )?
        .native_configuration_seed)
    }

    /// Constructs FinalChain with a concrete genesis root and explicit Ficus activation.
    ///
    /// Inputs and root-validation errors match [`Self::new_with_genesis_state_root`].
    /// `ficus_activation_period` is immutable for the resulting chain, applies
    /// inclusively to native DPoS serialization, and uses
    /// `FinalChainBlockNumber::MAX` as its disabled sentinel.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_genesis_state_root_and_ficus_activation(
        storage: Arc<Storage>,
        block_gas_limit: FinalChainGas,
        genesis_timestamp: u64,
        genesis_state_root: ethereum_types::H256,
        enforce_genesis_state_root: bool,
        genesis_accounts: Vec<GenesisAccount>,
        genesis_validators: Vec<GenesisValidator>,
        genesis_dpos_config: GenesisDposConfig,
        rewards_config: FinalChainRewardsConfig,
        ficus_activation_period: FinalChainBlockNumber,
    ) -> Result<Self> {
        let PreparedFinalChainGenesis {
            native_configuration_seed,
            genesis_accounts,
            genesis_vrf_keys,
            mut genesis_dpos_snapshot,
            rewards_config,
            dag_vdf_sortition_max_vote_count,
        } = Self::prepare_genesis(
            block_gas_limit,
            genesis_timestamp,
            genesis_state_root,
            enforce_genesis_state_root,
            genesis_accounts,
            genesis_validators,
            &genesis_dpos_config,
            rewards_config,
            ficus_activation_period,
        )?;
        let (rewards_stats_runtime_head, rewards_stats_runtime) =
            rewards_stats_runtime_from_storage(&storage, &rewards_config, true)?;
        let dpos_delegation_locking_period = rewards_config.dpos_delegation_locking_period;
        let dpos_cornus_period = rewards_config.cornus_period;
        let dpos_cornus_delegation_locking_period = rewards_config.cornus_delegation_locking_period;
        let dpos_phalaenopsis_period = rewards_config.phalaenopsis_period;
        let dpos_cacti_period = rewards_config.cacti_period;
        let dpos_cacti_delegation_locking_period = rewards_config.cacti_delegation_locking_period;
        let existing_genesis_header = storage.final_chain().block_header_raw(0)?.is_some();
        let existing_head = storage
            .final_chain()
            .meta_value(Self::DB_META_LAST_NUMBER)?
            .is_some();
        let existing_genesis_snapshot = storage.final_chain().dpos_snapshot_raw(0)?.is_some();
        let owned_fresh_genesis = owned_genesis_initialization(
            existing_genesis_header,
            existing_head,
            existing_genesis_snapshot,
        )?;
        let genesis_validator_row_authority = if !owned_fresh_genesis {
            ValidatorRowAuthority::CompatibilityOnly
        } else {
            ValidatorRowAuthority::Complete(
                genesis_dpos_snapshot
                    .total_stakes
                    .keys()
                    .map(|address| {
                        (
                            *address,
                            if rewards_config.magnolia_period.is_genesis() {
                                ValidatorRowShape::Extended
                            } else {
                                ValidatorRowShape::LegacyV1
                            },
                        )
                    })
                    .collect(),
            )
        };
        genesis_dpos_snapshot.validator_row_authority = genesis_validator_row_authority;
        let final_chain = FinalChain {
            native_configuration_seed,
            correction_policy: FinalChainCorrectionPolicy::Fixed(
                rustaxa_types::evm_correction::CorrectionStage::Historical,
            ),
            storage,
            block_gas_limit,
            genesis_timestamp,
            genesis_state_root,
            enforce_genesis_state_root,
            genesis_vrf_keys: genesis_vrf_keys.clone(),
            dpos_eligibility_balance_threshold: genesis_dpos_config.eligibility_balance_threshold,
            dpos_vote_eligibility_balance_step: genesis_dpos_config.vote_eligibility_balance_step,
            dpos_validator_maximum_stake: genesis_dpos_config.validator_maximum_stake,
            dpos_minimum_deposit: genesis_dpos_config.minimum_deposit,
            dpos_commission_change_delta: genesis_dpos_config.commission_change_delta,
            dpos_commission_change_frequency: genesis_dpos_config.commission_change_frequency,
            dpos_delegation_delay: genesis_dpos_config.delegation_delay,
            dpos_delegation_locking_period,
            dpos_cornus_period,
            dpos_cornus_delegation_locking_period,
            dpos_phalaenopsis_period,
            dpos_cacti_period,
            dpos_cacti_delegation_locking_period,
            dag_vdf_sortition_max_vote_count,
            dag_vdf_sortition_total_vote_count_until_period: genesis_dpos_config
                .dag_vdf_sortition_total_vote_count_until_period,
            rewards_config,
            ficus_activation_period,
            #[cfg(feature = "synthetic-fixtures")]
            synthetic_legacy_distribution_orders: Mutex::new(BTreeMap::new()),
            #[cfg(feature = "synthetic-fixtures")]
            synthetic_batched_lifecycle: false,
            rewards_stats_runtime: Mutex::new(FinalChainRewardsStatsRuntimeState {
                durable_head: rewards_stats_runtime_head,
                generation: 0,
                runtime: rewards_stats_runtime,
            }),
            reward_scheduler_runtime: Mutex::new(FinalChainRewardSchedulerRuntime::new(
                rewards_stats_runtime_head,
            )),
            account_snapshots: Mutex::new(BTreeMap::from([(
                FinalChainBlockNumber::GENESIS,
                genesis_accounts,
            )])),
            dpos_snapshots: Mutex::new(HashMap::from([(
                FinalChainBlockNumber::GENESIS,
                genesis_dpos_snapshot,
            )])),
        };
        if final_chain.rewards_config.aspen_part_two_period == FinalChainBlockNumber::GENESIS {
            let mut snapshots = final_chain
                .dpos_snapshots
                .lock()
                .map_err(|_| anyhow::anyhow!("final-chain DPoS snapshot lock poisoned"))?;
            let genesis = snapshots
                .get_mut(&FinalChainBlockNumber::GENESIS)
                .ok_or_else(|| anyhow::anyhow!("genesis DPoS snapshot is unavailable"))?;
            let supply = final_chain.initial_aspen_part_two_supply(genesis)?;
            genesis.aspen_supply_state = AspenSupplyState::Migrated {
                total_supply: StoredDposTokenAmount::canonical_after_mutation(supply),
                current_yield: final_chain.aspen_genesis_yield(supply),
            };
        }
        final_chain.ensure_genesis_header()?;
        let head = final_chain.last_block_number_typed()?;
        let [accounts, dpos] = if head.is_genesis() {
            Default::default()
        } else {
            final_chain
                .storage
                .final_chain()
                .retained_snapshot_rows_through(head.as_u64())?
        };
        final_chain.load_persisted_account_snapshots(accounts)?;
        final_chain.load_persisted_dpos_snapshots(dpos)?;
        Ok(final_chain)
    }

    pub(super) fn ensure_genesis_header(&self) -> Result<(), anyhow::Error> {
        if let Some(existing) = self.storage.final_chain().block_header_raw(0)? {
            let existing =
                StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&existing))?;
            if self.enforce_genesis_state_root && existing.state_root != self.genesis_state_root {
                anyhow::bail!(
                    "FINAL_CHAIN_CONCRETE_ROOT_REBUILD_REQUIRED: genesis state root mismatch"
                );
            }
            return Ok(());
        }
        if self
            .storage
            .final_chain()
            .meta_value(Self::DB_META_LAST_NUMBER)?
            .is_some()
        {
            return Ok(());
        }

        let stored_header = StoredFinalChainBlockHeader {
            parent_hash: ethereum_types::H256::zero(),
            state_root: self.genesis_state_root,
            transactions_root: empty_trie_root(),
            receipts_root: empty_trie_root(),
            log_bloom: FinalChainLogBloom::ZERO,
            gas_used: rustaxa_types::FinalChainGas::ZERO,
            total_reward: DposTokenAmount::zero(),
        };
        let stored_header_rlp = StoredBlockHeaderRlpOwned::from(&stored_header);
        let full_header = LegacyBlockHeaderRlp::try_from(LegacyBlockHeaderRlpInput::new(
            StoredBlockHeaderRlp::new(stored_header_rlp.as_bytes()),
            self.block_gas_limit.as_u64(),
            self.genesis_timestamp,
        ))?;
        let snapshot = self
            .dpos_snapshots
            .lock()
            .map_err(|_| anyhow::anyhow!("genesis DPoS snapshot lock poisoned"))?
            .get(&FinalChainBlockNumber::GENESIS)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("genesis DPoS snapshot missing"))?;
        let snapshot = encode_dpos_snapshot_rlp(&snapshot)?;
        self.storage
            .final_chain()
            .write_block_header_with_snapshots(
                0,
                full_header.hash()?,
                stored_header_rlp.as_bytes(),
                empty_receipts_rlp().as_slice(),
                Some(&snapshot),
                None,
            )
    }
}
