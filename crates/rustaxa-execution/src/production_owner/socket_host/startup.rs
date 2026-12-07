//! Starts the native network listener and its worker.

use super::*;

impl ProductionNetworkHost {
    /// Binds a listener and starts network work on a dedicated Rust thread.
    pub fn start(
        application: &ProductionApplication,
        settings: ProductionNetworkSettings,
    ) -> Result<Self> {
        Self::start_inner(
            application,
            settings,
            None,
            ProductionNetworkObservers::default(),
            |socket, discovery, chain_id| {
                bind_transport(
                    SocketSettings {
                        listen: socket.listen,
                        max_peers: socket.max_peers,
                    },
                    &socket.secret,
                    discovery,
                    chain_id,
                )
            },
        )
    }

    /// Starts TCP and discovery with wallet zero of the consensus key owner.
    /// Slashing uses the same owner's ordered wallets.
    pub fn start_with_keys(
        application: &ProductionApplication,
        settings: ProductionNetworkSettings<SocketSettings>,
        keys: Arc<ProductionNodeKeys>,
    ) -> Result<Self> {
        Self::start_with_keys_and_observers(
            application,
            settings,
            keys,
            ProductionNetworkObservers::default(),
        )
    }

    /// Starts native networking with optional local dashboard observers.
    pub fn start_with_keys_and_observers(
        application: &ProductionApplication,
        settings: ProductionNetworkSettings<SocketSettings>,
        keys: Arc<ProductionNodeKeys>,
        observers: ProductionNetworkObservers,
    ) -> Result<Self> {
        ensure!(
            settings.wallet_secrets.is_empty(),
            "native network requires a single key owner"
        );
        let key = keys.network_key()?;
        Self::start_inner(
            application,
            settings,
            Some(keys),
            observers,
            move |socket, discovery, chain_id| bind_transport(socket, &key, discovery, chain_id),
        )
    }

    pub(super) fn start_inner<S>(
        application: &ProductionApplication,
        settings: ProductionNetworkSettings<S>,
        keys: Option<Arc<ProductionNodeKeys>>,
        observers: ProductionNetworkObservers,
        bind: impl FnOnce(
            S,
            Option<ValidatorDiscovery>,
            u64,
        ) -> Result<(SocketHost, Option<discovery_io::DiscoveryIo>)>,
    ) -> Result<Self> {
        ensure!(
            !settings.transaction_interval.is_zero(),
            "zero transaction gossip interval"
        );
        let (mut socket, discovery) = bind(settings.socket, settings.discovery, settings.chain_id)?;
        let queue_limit = settings.pressure.queue_limit;
        socket.configure_pressure(settings.pressure);
        socket.configure_packet_collector(observers.packets.clone());
        let connection_metrics = socket.connection_metrics();
        let shutdown = socket.shutdown_handle();
        let worker_shutdown = shutdown.clone();
        let address = socket.address();
        let discovery_address = discovery.as_ref().map(discovery_io::DiscoveryIo::address);
        let stop = Arc::new(AtomicBool::new(false));
        let ready = Arc::new(AtomicUsize::new(0));
        let keys = match keys {
            Some(keys) => keys,
            None => Arc::new(ProductionNodeKeys::from_legacy_keys(
                settings.wallet_secrets,
            )?),
        };
        let slashing_submitters = vote_slashing::slashing_submitters(&keys);
        let observations = settings
            .public_observations
            .then(|| Arc::new(Mutex::new(queries::ObservationQueue::default())));
        let runtime =
            RuntimeStatus::new(queue_limit, settings.metrics_enabled, observers.enabled());
        #[cfg(feature = "packet_pipeline_bench")]
        let runtime = RuntimeStatus {
            benchmark: socket
                .is_benchmark()
                .then(|| benchmark::SchedulerControl::new(observers.packets.is_some()))
                .transpose()?,
            ..runtime
        };
        let runtime = Arc::new(runtime);
        let clock_start = Instant::now();
        let expects_peers = discovery
            .as_ref()
            .is_some_and(discovery_io::DiscoveryIo::expects_peers);
        let state = Arc::new(Mutex::new(Some(Worker {
            #[cfg(feature = "packet_pipeline_bench")]
            benchmark_outcomes: runtime.benchmark.as_ref().map(|_| Box::default()),
            #[cfg(feature = "packet_pipeline_bench")]
            benchmark_dag_costs: (runtime.benchmark.is_some()
                && std::env::var_os("RUSTAXA_PIPELINE_DAG_CPU").is_some())
            .then(Box::default),
            #[cfg(feature = "packet_pipeline_bench")]
            slow_peer_trace: None,
            socket,
            client: application.network_client(),
            query: application.query_client(),
            peers: BTreeMap::new(),
            blacklist: HashMap::new(),
            blacklist_timeout: settings.peer_blacklist_timeout,
            disable_peer_blacklist: settings.disable_peer_blacklist,
            transaction_cache_size: settings.transaction_cache_size,
            next_egress_id: 1 << 63,
            chain_id: settings.chain_id,
            keys,
            slashing_submitters,
            vote_accepting_periods: settings.vote_accepting_periods,
            vote_accepting_rounds: settings.vote_accepting_rounds,
            vote_accepting_steps: settings.vote_accepting_steps,
            sync_level_size: settings.sync_level_size,
            clock_start,
            peer_log: diagnostics::PeerLog::new(clock_start, expects_peers),
            sync_session: None,
            deferred_sync: Default::default(),
            deferred_relays: Default::default(),
            sync_log: Default::default(),
            sync_metrics: runtime.sync_metrics.clone(),
            discovery,
            observations: observations.clone(),
            observers,
            packet_observation: Default::default(),
        })));
        let worker_state = state.clone();
        let worker_runtime = runtime.clone();
        let (malicious_reports, reports) = sync_channel(32);
        let worker_stop = stop.clone();
        let worker_ready = ready.clone();
        let handle = thread::Builder::new()
            .name("tarcap-scheduler".into())
            .spawn(move || {
                let result = Worker::run(
                    &worker_state,
                    &worker_stop,
                    &worker_ready,
                    settings.transaction_interval,
                    &worker_runtime,
                    reports,
                );
                worker_stop.store(true, Ordering::Release);
                worker_shutdown.stop();
                let stopped_worker = worker_state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Some(mut worker) = stopped_worker {
                    if let Some(discovery) = &worker.discovery {
                        discovery.save();
                    }
                    worker.finish_deferred_sync(true);
                    worker.end_host_sync();
                }
                worker_ready.store(0, Ordering::Release);
                worker_runtime
                    .packet_queue_depth
                    .store(0, Ordering::Release);
                *worker_runtime
                    .sync
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = SyncStatus::default();
                if let Err(error) = result {
                    tracing::error!(target: "rustaxa::network", event = "network_worker_failed",
                        error = %format_args!("{error:#}"), "Network worker stopped");
                }
            })?;
        Ok(Self {
            address,
            discovery_address,
            ready,
            stop,
            worker: Mutex::new(Some(handle)),
            state,
            runtime,
            connection_metrics,
            malicious_reports,
            shutdown,
            observations,
        })
    }
}
