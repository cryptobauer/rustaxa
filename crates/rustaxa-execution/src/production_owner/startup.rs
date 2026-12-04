//! Opens and restores the paired validator stores.

use super::{
    ExecutionMetrics, ProductionApplication, ProductionBootstrapConfig, ProductionOwnerInner,
    capture_concrete_failure, operator_error_class, vrf,
};
use anyhow::{Result, ensure};
use rustaxa_consensus::BoundConsensusApplication;
use rustaxa_storage::{
    ConcreteStateLifecycle, ConcreteStoreState, Config, Storage,
    application_control::ApplicationConcreteState,
};
use std::sync::{Arc, RwLock};
use std::time::Instant;

impl ProductionApplication {
    /// Opens the selected chain. An unused storage root receives a genesis pair.
    /// Partial stores follow the existing qualification checks and fail startup.
    pub fn open<'a>(
        config: ProductionBootstrapConfig,
        keys: impl ExactSizeIterator<Item = &'a [u8]>,
    ) -> Result<Self> {
        Self::open_selected(config, keys, true, false)
    }

    /// Opens the selected chain and takes custody of its ordered VRF keys.
    /// An unused storage root receives a genesis pair.
    pub fn open_startup(startup: rustaxa_config::ProductionStartup) -> Result<Self> {
        Self::open_startup_with_metrics(startup, false)
    }

    /// Opens the selected chain with optional execution and storage metrics.
    pub fn open_startup_with_metrics(
        startup: rustaxa_config::ProductionStartup,
        metrics_enabled: bool,
    ) -> Result<Self> {
        let (selected, concrete_path, keys) = startup.into_parts();
        Self::open_selected(
            ProductionBootstrapConfig {
                selected: Arc::from(selected),
                concrete_path,
            },
            keys.iter().map(|key| key.as_slice()),
            true,
            metrics_enabled,
        )
    }

    /// Restores an existing chain and takes custody of its ordered VRF keys.
    /// Each borrowed key must match the selected wallet identity. A mismatch
    /// fails startup before the owner opens storage.
    pub fn open_existing<'a>(
        config: ProductionBootstrapConfig,
        keys: impl ExactSizeIterator<Item = &'a [u8]>,
    ) -> Result<Self> {
        Self::open_selected(config, keys, false, false)
    }

    pub(super) fn open_selected<'a>(
        config: ProductionBootstrapConfig,
        keys: impl ExactSizeIterator<Item = &'a [u8]>,
        initialize_if_empty: bool,
        metrics_enabled: bool,
    ) -> Result<Self> {
        let mut starting_period = None;
        let started = Instant::now();
        tracing::info!(target: "rustaxa::storage", event = "storage_recovery_started",
            "Starting storage recovery");
        let (result, storage_operation) = capture_concrete_failure(|| {
            Self::restore(config, keys, initialize_if_empty, &mut starting_period)
        });
        let elapsed = started.elapsed();
        let elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        match &result {
            Ok(_) => tracing::info!(target: "rustaxa::storage",
                event = "storage_recovery_completed", starting_period,
                elapsed_ms, "Storage recovery completed"),
            Err(error) => {
                tracing::error!(target: "rustaxa::storage", event = "storage_operation_failed",
                    operation = "restore", period = starting_period, elapsed_ms, storage_operation,
                    error_class = operator_error_class(error).unwrap_or("other"),
                    "Cannot restore storage")
            }
        }
        result.map(|(mut inner, restored_period)| {
            inner.metrics =
                metrics_enabled.then(|| Box::new(ExecutionMetrics::new(elapsed, restored_period)));
            Self {
                inner: Arc::new(inner),
            }
        })
    }

    fn restore<'a>(
        config: ProductionBootstrapConfig,
        keys: impl ExactSizeIterator<Item = &'a [u8]>,
        initialize_if_empty: bool,
        starting_period: &mut Option<u64>,
    ) -> Result<(ProductionOwnerInner, u64)> {
        let vrf =
            vrf::ProductionVrfKeys::bind(&config.selected.bootstrap().signing_identities, keys)?;
        let selected_bootstrap = || {
            rustaxa_consensus::production_bootstrap::application_bootstrap_from_selected(
                &config.selected,
            )
        };
        let bootstrap = selected_bootstrap()?;
        ensure!(
            bootstrap.schema_major != 0,
            "CONSENSUS_APPLICATION_SCHEMA_MAJOR_ZERO"
        );
        let storage_path = bootstrap.storage_path.clone();
        let genesis_hash = bootstrap.storage_genesis_hash;
        let primary_path = storage_path.join("db");
        if initialize_if_empty && !primary_path.exists() && !config.concrete_path.exists() {
            ensure!(
                config.concrete_path == storage_path.join("state_db"),
                "PRODUCTION_CONCRETE_PATH_MISMATCH"
            );
            bootstrap.initialize_fresh()?;
        }
        ensure!(primary_path.is_dir(), "PRODUCTION_PRIMARY_PATH_MISSING");
        ensure!(
            config.concrete_path.is_dir(),
            "PRODUCTION_CONCRETE_PATH_MISSING"
        );
        ensure!(
            primary_path.canonicalize()? != config.concrete_path.canonicalize()?,
            "PRODUCTION_DATABASE_PATHS_OVERLAP"
        );
        let chain = rustaxa_types::concrete_lifecycle::concrete_chain_config_identity(genesis_hash);
        let format = ConcreteStateLifecycle::inspect_startup(&config.concrete_path, chain)?;
        let primary = Config::new(storage_path);
        let (storage, mut lifecycle) = match format {
            ConcreteStoreState::Rustaxa(inspected) => {
                *starting_period = Some(inspected.committed.period.as_u64());
                let storage = if inspected.imported_anchor.is_some() {
                    Storage::open_taraxa(primary, false)?
                } else {
                    Storage::open_existing(primary)?
                };
                let lifecycle = ConcreteStateLifecycle::open(
                    &config.concrete_path,
                    chain,
                    inspected.committed,
                )?;
                ensure!(
                    lifecycle.observation()? == *inspected,
                    "PRODUCTION_CONCRETE_CHANGED_DURING_OPEN"
                );
                (storage, lifecycle)
            }
            ConcreteStoreState::Taraxa(committed) => {
                *starting_period = Some(committed.period.as_u64());
                let storage = Storage::open_taraxa(primary, false)?;
                let bootstrap = selected_bootstrap()?;
                ensure!(
                    storage
                        .final_chain()
                        .concrete_state_pairing_raw()?
                        .is_none(),
                    "Paired Rustaxa primary store has no matching concrete provenance"
                );
                BoundConsensusApplication::check_legacy_primary(&bootstrap, &storage, committed)?;
                let eligible_votes = BoundConsensusApplication::legacy_eligible_total_vote_count(
                    &bootstrap,
                    &storage,
                    &config.concrete_path,
                    committed,
                    committed.period,
                )?;
                tracing::info!(target: "rustaxa::storage", event = "taraxa_snapshot_head",
                    period = committed.period.as_u64(), eligible_votes,
                    "Verified Taraxa snapshot head and read eligible vote count");
                let lifecycle =
                    ConcreteStateLifecycle::adopt_taraxa(&config.concrete_path, chain, committed)?;
                (storage, lifecycle)
            }
        };
        let inspected = lifecycle.observation()?;
        if let Some(anchor) = inspected.imported_anchor {
            BoundConsensusApplication::enroll_imported_pair(
                &selected_bootstrap()?,
                &storage,
                &lifecycle,
            )?;
            tracing::info!(target: "rustaxa::consensus", event = "imported_consensus_participation",
                anchor_period = anchor.period.as_u64(),
                "Local PBFT voting requires successful period execution for each proposed block");
        }
        tracing::info!(target: "rustaxa::storage", event = "storage_recovery_head",
            starting_period = inspected.committed.period.as_u64(), "Read durable starting period");
        let storage = Arc::new(storage);
        let owner = Arc::new(storage.claim_application_owner()?);
        let publication_started = Instant::now();
        BoundConsensusApplication::recover_existing_publication(
            &config.selected,
            &storage,
            &owner,
            &mut lifecycle,
        )?;
        let restored_period = lifecycle.prior_reader().identity().period.as_u64();
        tracing::debug!(target: "rustaxa::storage", event = "storage_recovery_step",
            operation = "recover_publication", starting_period = inspected.committed.period.as_u64(),
            elapsed_ms = u64::try_from(publication_started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "Checked incomplete publication");
        let restore_started = Instant::now();
        let concrete = Arc::new(ApplicationConcreteState::new(
            Arc::clone(&owner),
            lifecycle,
        )?);
        let schedule = BoundConsensusApplication::prepare_existing_schedule(
            &config.selected,
            &storage,
            &owner,
            &concrete,
        )?;
        let (application, publication) =
            BoundConsensusApplication::restore_existing_for_execution_owner(
                &config.selected,
                storage,
                owner,
                schedule,
                concrete,
            )?;
        tracing::debug!(target: "rustaxa::storage", event = "storage_recovery_step",
            operation = "restore_application", elapsed_ms = u64::try_from(restore_started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "Restored application state");
        Ok((
            ProductionOwnerInner {
                application,
                publication,
                vrf,
                signing_metrics: vrf::SigningMetrics::default(),
                public_submission: RwLock::default(),
                metrics: None,
            },
            restored_period,
        ))
    }
}
