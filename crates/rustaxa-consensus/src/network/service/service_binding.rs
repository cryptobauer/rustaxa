//! Binds the consensus ingress, storage, and PBFT owner to the network effect API.

use super::*;

impl ConsensusNetworkService {
    /// Constructs the single native network service for a restored PBFT root.
    ///
    /// `pillar_blocks_interval` must be greater than one while Ficus is
    /// enabled. A `u64::MAX` activation preserves the legacy disabled-Ficus
    /// configuration, where the interval is ignored. `sync_level_size` must be
    /// nonzero; light-node history is interpreted only when `is_light_node` is
    /// true. The sibling handles must come from the same restoration graph;
    /// clones then observe their shared native state.
    #[allow(
        clippy::too_many_arguments,
        reason = "The network service binds independent service ports at startup."
    )]
    pub(crate) fn new(
        pillar: PillarChainService,
        verified_votes: PbftVerifiedVotesService,
        chain: PbftChainService,
        proposed_blocks: ProposedBlocksService,
        manager: crate::pbft_manager::PbftManagerService,
        storage: Arc<Storage>,
        ficus_activation_period: u64,
        pillar_blocks_interval: u64,
        deep_syncing_threshold: u64,
        sync_level_size: u64,
        is_light_node: bool,
        light_node_history: u64,
        node_identity: NetworkNodeIdentity,
    ) -> Result<Self> {
        ensure!(
            ficus_activation_period == u64::MAX || pillar_blocks_interval > 1,
            "PBFT_SERVICE_PILLAR_BLOCKS_INTERVAL_MUST_EXCEED_ONE"
        );
        ensure!(sync_level_size > 0, "PBFT_SERVICE_SYNC_LEVEL_SIZE_ZERO");
        Ok(Self {
            api: Arc::new(Mutex::new(
                ConsensusNetworkApi::with_pillar_schedule_and_sync(
                    ficus_activation_period,
                    pillar_blocks_interval,
                    deep_syncing_threshold,
                ),
            )),
            pillar,
            verified_votes,
            chain,
            proposed_blocks,
            manager,
            storage,
            sync_level_size,
            is_light_node,
            light_node_history,
            node_identity,
        })
    }

    pub(super) fn lock_api(&self) -> Result<MutexGuard<'_, ConsensusNetworkApi>> {
        Self::lock_shared_api(&self.api)
    }

    pub(super) fn lock_shared_api(
        api: &Arc<Mutex<ConsensusNetworkApi>>,
    ) -> Result<MutexGuard<'_, ConsensusNetworkApi>> {
        api.lock()
            .map_err(|_| anyhow!("CONSENSUS_NETWORK_SERVICE_LOCK_POISONED"))
    }
}

impl ConsensusNetworkApi {
    /// Creates an empty network/tarcap API facade.
    #[must_use]
    #[cfg(test)]
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn with_pillar_schedule(
        ficus_activation_period: u64,
        pillar_blocks_interval: u64,
    ) -> Self {
        Self::with_pillar_schedule_and_sync(ficus_activation_period, pillar_blocks_interval, 10)
    }

    fn with_pillar_schedule_and_sync(
        ficus_activation_period: u64,
        pillar_blocks_interval: u64,
        deep_syncing_threshold: u64,
    ) -> Self {
        Self {
            ficus_activation_period,
            pillar_blocks_interval,
            next_effect_id: 1,
            next_vote_bundle_id: 1,
            next_egress_token: 1,
            next_transaction_gossip_account: 0,
            pending_effects: VecDeque::new(),
            proposal_egress_effects: HashSet::new(),
            pending_vote_admissions: HashMap::new(),
            pending_vote_bundles: HashMap::new(),
            pending_pillar_vote_admissions: HashMap::new(),
            pending_egress: HashMap::new(),
            outstanding_effects: HashMap::new(),
            completed_dependency_status: HashMap::new(),
            pbft_sync: NetworkPbftSyncLifecycle::new(deep_syncing_threshold),
        }
    }
}
