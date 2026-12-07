//! Validates PBFT configuration and restores the shared service graph.

use super::*;

/// Validated immutable configuration for native PBFT service restoration.
///
/// Millisecond values constrained by the legacy manager runtime are already
/// narrowed to `u32` by the external adapter. Construction derives the current
/// period and Cacti activation from the restored PBFT-chain head; callers
/// cannot inject either fact. Ficus activation and pillar interval configure
/// the immutable pillar request schedule. PBFT sync limits and retained-history
/// facts configure native response service; the sync level must be nonzero.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PbftServiceConfig {
    pub genesis_lambda_ms: u32,
    pub cacti_lambda_max_ms: u32,
    pub cacti_lambda_default_ms: u32,
    pub cacti_block: u64,
    pub max_exponential_lambda_ms: u64,
    pub max_steps: u64,
    /// Explicit deadline for clients that supply a fixed timing policy.
    pub deadline_ms: u64,
    /// Cacti propagation floors in milliseconds for the first and later rounds.
    pub block_propagation_ms: Option<(u32, u32)>,
    pub polling_interval_ms: u64,
    pub report_malicious_behaviour: bool,
    pub magnolia_activation_period: u64,
    /// First PBFT period where the Ficus pillar schedule is active.
    pub ficus_activation_period: u64,
    /// Number of PBFT periods between pillar blocks; must exceed one.
    pub pillar_blocks_interval: u64,
    /// Maximum finalized periods served by one PBFT sync request.
    pub sync_level_size: u64,
    /// Finalized-period distance at which native PBFT sync enters deep-sync mode.
    pub deep_syncing_threshold: u64,
    /// Whether this node retains only bounded finalized history.
    pub is_light_node: bool,
    /// Number of finalized PBFT periods retained by a light node.
    pub light_node_history: u64,
    /// Exact immutable identity advertised and validated by the status pipeline.
    pub network_identity: crate::network_api::NetworkNodeIdentity,
    /// PBFT committee size used by strict sync-certificate validation.
    pub committee_size: u64,
    /// Proposal committee size used by strict sync-certificate validation.
    pub number_of_proposers: u64,
    pub dag_blocks_size: u64,
    pub ghost_path_move_back: u64,
    pub node_version: (u16, u16, u16, u16),
    pub node_version_suffix: Vec<u8>,
    pub default_pbft_gas_limit: u64,
    pub cornus_activation_period: u64,
    pub cornus_pbft_gas_limit: u64,
    /// Immutable policy used by synced-block admission and finalization.
    pub process_synced_policy: PbftProcessSyncedPolicy,
}

/// Native policy facts required to finalize accepted synced PBFT blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PbftProcessSyncedPolicy {
    /// Immutable EIP-155 chain identifier used by native slashing transactions.
    pub chain_id: u64,
    pub lambda_min_ms: u32,
    pub lambda_change_interval: u32,
    pub lambda_change_ms: u32,
    pub consensus_delay_ms: u32,
    pub dpos_blocks_per_year: u32,
    pub recently_finalized_factor: u64,
}

impl PbftServiceConfig {
    /// Builds immutable native PBFT bootstrap policy from flat application inputs.
    ///
    /// Millisecond and annual-block values constrained by legacy runtime widths
    /// are checked before construction. Overflow returns a stable field-specific
    /// startup error and no partial configuration; all remaining inputs are
    /// preserved exactly in the returned PBFT and synced-processing policies.
    #[allow(
        clippy::too_many_arguments,
        reason = "The constructor receives the separate runtime PBFT timing and sync settings."
    )]
    pub fn from_runtime_values(
        genesis_lambda_ms: u64,
        cacti_lambda_max_ms: u64,
        cacti_lambda_default_ms: u64,
        cacti_block: u64,
        max_exponential_lambda_ms: u64,
        max_steps: u64,
        deadline_ms: u64,
        polling_interval_ms: u64,
        report_malicious_behaviour: bool,
        magnolia_activation_period: u64,
        ficus_activation_period: u64,
        pillar_blocks_interval: u64,
        sync_level_size: u64,
        deep_syncing_threshold: u64,
        is_light_node: bool,
        light_node_history: u64,
        committee_size: u64,
        number_of_proposers: u64,
        dag_blocks_size: u64,
        ghost_path_move_back: u64,
        node_version: (u16, u16, u16, u16),
        node_version_suffix: Vec<u8>,
        default_pbft_gas_limit: u64,
        cornus_activation_period: u64,
        cornus_pbft_gas_limit: u64,
        lambda_min_ms: u64,
        lambda_change_interval: u64,
        lambda_change_ms: u64,
        consensus_delay_ms: u64,
        dpos_blocks_per_year: u64,
        recently_finalized_factor: u64,
        chain_id: u64,
    ) -> Result<Self> {
        let narrow = |value, field| {
            u32::try_from(value).map_err(|_| anyhow!("CONSENSUS_STARTUP_{field}_OVERFLOW"))
        };
        Ok(Self {
            genesis_lambda_ms: narrow(genesis_lambda_ms, "GENESIS_LAMBDA")?,
            cacti_lambda_max_ms: narrow(cacti_lambda_max_ms, "CACTI_LAMBDA_MAX")?,
            cacti_lambda_default_ms: narrow(cacti_lambda_default_ms, "CACTI_LAMBDA_DEFAULT")?,
            cacti_block,
            max_exponential_lambda_ms,
            max_steps,
            deadline_ms,
            block_propagation_ms: None,
            polling_interval_ms,
            report_malicious_behaviour,
            magnolia_activation_period,
            ficus_activation_period,
            pillar_blocks_interval,
            sync_level_size,
            deep_syncing_threshold,
            is_light_node,
            light_node_history,
            network_identity: crate::network_api::NetworkNodeIdentity {
                chain_id,
                genesis_hash: [0; 32],
                node_major_version: u32::from(node_version.0),
                node_minor_version: u32::from(node_version.1),
                node_patch_version: u32::from(node_version.2),
                is_light_node,
                light_node_history,
            },
            committee_size,
            number_of_proposers,
            dag_blocks_size,
            ghost_path_move_back,
            node_version,
            node_version_suffix,
            default_pbft_gas_limit,
            cornus_activation_period,
            cornus_pbft_gas_limit,
            process_synced_policy: PbftProcessSyncedPolicy {
                chain_id,
                lambda_min_ms: narrow(lambda_min_ms, "LAMBDA_MIN")?,
                lambda_change_interval: narrow(lambda_change_interval, "LAMBDA_CHANGE_INTERVAL")?,
                lambda_change_ms: narrow(lambda_change_ms, "LAMBDA_CHANGE_MS")?,
                consensus_delay_ms: narrow(consensus_delay_ms, "CONSENSUS_DELAY")?,
                dpos_blocks_per_year: narrow(dpos_blocks_per_year, "DPOS_BLOCKS_PER_YEAR")?,
                recently_finalized_factor,
            },
        })
    }
}

impl PbftService {
    /// Loads one finalized startup-replay period through manager-owned storage.
    ///
    /// Missing periods remain explicit in the returned native payload. Optional
    /// closest-lambda lookup, row decoding, and storage errors stay native.
    pub fn load_startup_replay_period(
        &self,
        period: u64,
        load_period_lambda: bool,
    ) -> Result<PbftManagerStartupReplayPeriod> {
        let manager = self.manager_state();
        load_pbft_manager_startup_replay_period(
            manager.storage.as_ref(),
            period,
            load_period_lambda,
        )
    }

    /// Restores the coherent native PBFT service graph from shared storage.
    ///
    /// Errors preserve construction order: pillar schedule and slashing
    /// configuration are checked first, followed by chain, verified votes,
    /// proposed blocks, manager runtime, pillar restoration, and network
    /// composition. No service root escapes on failure.
    pub fn restore(storage: Arc<Storage>, config: PbftServiceConfig) -> Result<Self> {
        Self::restore_with_manager_step(storage, config, false)
    }

    pub(crate) fn restore_with_deferred_manager_step(
        storage: Arc<Storage>,
        config: PbftServiceConfig,
    ) -> Result<Self> {
        Self::restore_with_manager_step(storage, config, true)
    }

    fn restore_with_manager_step(
        storage: Arc<Storage>,
        config: PbftServiceConfig,
        defer_manager_step: bool,
    ) -> Result<Self> {
        anyhow::ensure!(
            config.ficus_activation_period == u64::MAX || config.pillar_blocks_interval > 1,
            "PBFT_SERVICE_PILLAR_BLOCKS_INTERVAL_MUST_EXCEED_ONE"
        );
        let slashing = SlashingProofService::new(
            config.report_malicious_behaviour,
            config.magnolia_activation_period,
            SLASHING_PROOF_CACHE_MAX_SIZE,
            SLASHING_PROOF_CACHE_DELETE_STEP,
        )?;
        let chain = PbftChainService::restore(storage.clone())?;
        let verified_votes = PbftVerifiedVotesService::restore(storage.clone())?;
        let proposed_blocks = ProposedBlocksService::restore(storage.clone())?;
        let chain_head = chain.head();
        let mut runtime = prepare_pbft_manager_runtime_from_storage(
            &storage,
            PbftManagerStorageStartupFact {
                current_period: chain_head.size.saturating_add(1),
                cacti_active_at_chain_size: chain_head.size >= config.cacti_block,
                genesis_lambda_ms: config.genesis_lambda_ms,
                cacti_lambda_max_ms: config.cacti_lambda_max_ms,
                cacti_lambda_default_ms: config.cacti_lambda_default_ms,
                cacti_block: config.cacti_block,
                max_exponential_lambda_ms: config.max_exponential_lambda_ms,
                max_steps: config.max_steps,
                deadline_ms: config.deadline_ms,
                polling_interval_ms: config.polling_interval_ms,
            },
        )?;
        runtime.set_block_propagation_ms(config.block_propagation_ms);
        if !defer_manager_step {
            runtime.persist_prepared_startup_step(&storage)?;
        }
        let pillar = PillarChainService::restore(storage.clone())?;
        let manager = PbftManagerService::new(runtime, storage.clone(), chain.clone());
        let network = ConsensusNetworkService::new(
            pillar.clone(),
            verified_votes.clone(),
            chain.clone(),
            proposed_blocks.clone(),
            manager.clone(),
            storage.clone(),
            config.ficus_activation_period,
            config.pillar_blocks_interval,
            config.deep_syncing_threshold,
            config.sync_level_size,
            config.is_light_node,
            config.light_node_history,
            config.network_identity,
        )?;

        Ok(Self {
            strict_ingress: defer_manager_step,
            strict_network_vrf_cache: defer_manager_step.then(StrictVrfVerificationCache::default),
            execution_guard: None,
            manager,
            chain,
            proposed_blocks,
            verified_votes,
            local_vote_counters: OnceLock::new(),
            slashing,
            readiness: PbftServiceReadiness::pending(),
            pillar,
            network,
            sync_ingress: Mutex::new(None),
            sync_cert_bundle: Mutex::new(PbftSyncCertBundleRuntime {
                next_session_id: 1,
                active: None,
                last_report: None,
            }),
            committee_size: config.committee_size,
            number_of_proposers: config.number_of_proposers,
            dag_blocks_size: config.dag_blocks_size,
            ghost_path_move_back: config.ghost_path_move_back,
            node_version: config.node_version,
            node_version_suffix: config.node_version_suffix,
            slashing_enabled: config.report_malicious_behaviour,
            process_synced_policy: config.process_synced_policy,
            cacti_block: config.cacti_block,
            cacti_lambda_max_ms: config.cacti_lambda_max_ms,
            cacti_lambda_default_ms: config.cacti_lambda_default_ms,
            ficus_activation_period: config.ficus_activation_period,
            pillar_blocks_interval: config.pillar_blocks_interval,
            default_pbft_gas_limit: config.default_pbft_gas_limit,
            cornus_activation_period: config.cornus_activation_period,
            cornus_pbft_gas_limit: config.cornus_pbft_gas_limit,
        })
    }

    pub(crate) fn persist_prepared_startup_step(&self) -> Result<()> {
        let mut manager = self.manager.lock();
        let storage = Arc::clone(&manager.storage);
        manager.state.persist_prepared_startup_step(&storage)
    }
}
