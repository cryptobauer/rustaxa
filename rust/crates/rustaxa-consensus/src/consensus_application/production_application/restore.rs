//! Qualifies stored production state and restores the bound application.

use super::*;

struct QualifiedExisting {
    final_chain: Arc<FinalChain>,
    configuration: crate::ExecutionConfiguration,
    production_configuration: ProductionConfiguration,
    concrete: ConcreteLifecycleObservation,
    schedule: PbftExecutionSchedule,
}

pub(super) fn exact_status(storage: &Storage, field: StatusField, expected: u64) -> Result<()> {
    let raw = storage
        .get_raw(Column::Status, &[field as u8])?
        .context("PRODUCTION_REQUIRED_STATUS_MISSING")?;
    ensure!(
        raw.as_slice() == expected.to_le_bytes(),
        "PRODUCTION_STATUS_MISMATCH"
    );
    Ok(())
}

pub(super) fn read_committed_identity(storage: &Storage) -> Result<ConcreteStateIdentity> {
    let raw = storage
        .final_chain()
        .meta_value(FinalChain::DB_META_LAST_NUMBER)?
        .context("PRODUCTION_FINAL_CHAIN_HEAD_MISSING")?;
    let bytes: [u8; 8] = raw
        .as_slice()
        .try_into()
        .map_err(|_| anyhow::anyhow!("PRODUCTION_FINAL_CHAIN_HEAD_ENCODING"))?;
    let period = FinalChainBlockNumber::new(u64::from_le_bytes(bytes));
    let raw = storage
        .final_chain()
        .block_header_raw(period.as_u64())?
        .context("PRODUCTION_FINAL_CHAIN_HEADER_MISSING")?;
    let header = StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&raw))?;
    Ok(ConcreteStateIdentity {
        period,
        state_root: header.state_root.0,
    })
}

fn check_existing_sources(
    bootstrap: &ConsensusApplicationBootstrap,
    storage: &Storage,
    concrete: &ConcreteLifecycleObservation,
) -> Result<H256> {
    ensure!(
        bootstrap.schema_major != 0,
        "CONSENSUS_APPLICATION_SCHEMA_MAJOR_ZERO"
    );
    exact_status(
        storage,
        StatusField::DbMajorVersion,
        u64::from(bootstrap.schema_major),
    )?;
    exact_status(
        storage,
        StatusField::DbMinorVersion,
        u64::from(bootstrap.schema_minor),
    )?;
    exact_status(
        storage,
        StatusField::FinalChainRootPolicy,
        FINAL_CHAIN_CONCRETE_ROOT_POLICY_V1,
    )?;
    ensure!(
        storage.metadata().genesis_hash()?.as_deref()
            == Some(bootstrap.storage_genesis_hash.as_bytes()),
        "PRODUCTION_GENESIS_MISMATCH"
    );
    let pairing = storage
        .final_chain()
        .concrete_state_pairing_raw()?
        .context("PRODUCTION_CONCRETE_PAIRING_MISSING")?;
    let expected_chain = concrete_chain_config_identity(bootstrap.storage_genesis_hash);
    ensure!(
        concrete.identity.database_id != [0; 32]
            && concrete.identity.chain_id.as_slice() == expected_chain,
        "PRODUCTION_CONCRETE_IDENTITY_MISMATCH"
    );
    let mut canonical = RlpStream::new_list(4);
    canonical
        .append(&1_u64)
        .append(&bootstrap.storage_genesis_hash.as_bytes())
        .append(&concrete.identity.database_id.as_slice())
        .append(&concrete.identity.chain_id.as_slice());
    ensure!(
        canonical.out().as_ref() == pairing,
        "PRODUCTION_CONCRETE_PAIRING_MISMATCH"
    );
    ensure!(
        read_committed_identity(storage)? == concrete.committed,
        "PRODUCTION_RECOVERY_INPUT_REQUIRED: committed identities differ"
    );
    ensure!(
        concrete.pending_marker_rlp.is_empty()
            && storage
                .final_chain()
                .external_evm_pending_publication_raw()?
                .is_none()
            && storage
                .get_raw(Column::Status, PBFT_CERTIFIED_INTENT_KEY)?
                .is_none(),
        "PRODUCTION_RECOVERY_INPUT_REQUIRED: pending publication"
    );
    ensure!(
        storage.metadata().pbft_execution_schedule_raw()?.is_none(),
        "PRODUCTION_SCHEDULE_APPROVAL_UNAVAILABLE"
    );
    let head = load_persisted_pbft_chain_head_identity(storage)?
        .context("PRODUCTION_PBFT_HEAD_MISSING")?;
    ensure!(
        head.size == concrete.committed.period.as_u64(),
        "PRODUCTION_RECOVERY_INPUT_REQUIRED: PBFT head differs"
    );
    let restored = restore_pbft_chain_from_storage(storage)?;
    ensure!(
        !restored.initialized_default
            && restored.head.size == head.size
            && restored.head.last_pbft_block_hash == head.last_pbft_block_hash,
        "PRODUCTION_PBFT_HEAD_CHANGED"
    );
    if head.size != 0 {
        ensure!(
            storage.period().by_pbft_hash(head.last_pbft_block_hash)? == Some(head.size),
            "PRODUCTION_PBFT_PERIOD_MAPPING_MISMATCH"
        );
        ensure!(
            crate::pbft_chain::load_pbft_block_from_storage(storage, head.last_pbft_block_hash)?
                .found,
            "PRODUCTION_PBFT_BLOCK_MISSING"
        );
    }
    let genesis = storage
        .final_chain()
        .block_header_raw(0)?
        .context("PRODUCTION_GENESIS_HEADER_MISSING")?;
    for period in [0, concrete.committed.period.as_u64()] {
        ensure!(
            storage.final_chain().dpos_snapshot_raw(period)?.is_some()
                && storage
                    .final_chain()
                    .account_snapshot_raw(period)?
                    .is_some(),
            "PRODUCTION_NATIVE_SNAPSHOT_MISSING: period {period}"
        );
    }
    Ok(StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&genesis))?.state_root)
}

impl BoundConsensusApplication {
    /// Assembly only. The execution factory owns the concrete handle and all clients.
    /// Account facts must come from the opaque owned lifecycle, not a caller port.
    ///
    /// ```compile_fail
    /// use rustaxa_consensus::ApplicationCommittedStateReader;
    /// struct FabricatedAccounts;
    /// impl ApplicationCommittedStateReader for FabricatedAccounts {}
    /// ```
    #[doc(hidden)]
    pub fn restore_existing(
        selected: &rustaxa_native_config::SelectedProductionConfig,
        storage: Arc<Storage>,
        owner: Arc<ApplicationOwner>,
        schedule: PbftExecutionSchedule,
        concrete_state: Arc<ApplicationConcreteState>,
    ) -> Result<Self> {
        let bootstrap = crate::production_bootstrap::application_bootstrap_from_selected(selected)?;
        let admission = ProductionAdmissionPolicy::from_selected(selected);
        Self::restore_existing_components(
            bootstrap,
            storage,
            owner,
            schedule,
            concrete_state,
            admission,
        )
    }

    pub(super) fn restore_existing_components(
        mut bootstrap: ConsensusApplicationBootstrap,
        storage: Arc<Storage>,
        owner: Arc<ApplicationOwner>,
        schedule: PbftExecutionSchedule,
        concrete_state: Arc<ApplicationConcreteState>,
        admission: ProductionAdmissionPolicy,
    ) -> Result<Self> {
        ensure!(
            owner.is_for(&storage),
            "PRODUCTION_FOREIGN_APPLICATION_OWNER"
        );
        ensure!(
            concrete_state.is_for(&owner),
            "PRODUCTION_FOREIGN_CONCRETE_OWNER"
        );
        ensure!(
            schedule.activation_period().is_none(),
            "PRODUCTION_SCHEDULE_APPROVAL_UNAVAILABLE"
        );
        let qualified = {
            let read = owner.try_read(READ_WAIT)?;
            let concrete = concrete_state.observation(&read)?;
            let genesis_root = check_existing_sources(&bootstrap, &storage, &concrete)?;
            let input = &bootstrap.final_chain;
            let native = FinalChain::prepare_native_execution_configuration(
                input.block_gas_limit,
                input.genesis_timestamp,
                genesis_root,
                true,
                input.genesis_accounts.clone(),
                input.genesis_validators.clone(),
                &input.genesis_dpos,
                input.rewards.clone(),
                bootstrap.consensus.pbft.ficus_activation_period.into(),
            )?
            .fixed(CorrectionStage::Historical);
            let configuration = crate::ExecutionConfiguration::prepare(
                bootstrap.storage_genesis_hash,
                &native,
                &bootstrap.consensus,
                input.bridge_contract_address,
            )?;
            let production_configuration = ProductionConfiguration::new(&configuration, &admission);
            let expected_schedule = PbftExecutionSchedule::new(
                bootstrap.consensus.pbft.network_identity.chain_id,
                bootstrap.storage_genesis_hash.0,
                production_configuration.digest(),
                None,
            );
            ensure!(
                schedule == expected_schedule,
                "PRODUCTION_SCHEDULE_CONFIGURATION_MISMATCH"
            );
            schedule.verify_enrollment(None)?;
            certified_publication::check_rule_binding(&storage, &schedule)?;
            let final_chain = Arc::new(
                FinalChain::new_with_genesis_state_root_and_ficus_activation(
                    Arc::clone(&storage),
                    input.block_gas_limit,
                    input.genesis_timestamp,
                    genesis_root,
                    true,
                    input.genesis_accounts.clone(),
                    input.genesis_validators.clone(),
                    input.genesis_dpos.clone(),
                    input.rewards.clone(),
                    bootstrap.consensus.pbft.ficus_activation_period.into(),
                )?,
            );
            let captured = crate::ExecutionConfiguration::capture(
                &storage,
                bootstrap.storage_genesis_hash,
                &final_chain,
                &bootstrap.consensus,
                input.bridge_contract_address,
            )?;
            ensure!(
                captured == configuration,
                "PRODUCTION_CONFIGURATION_CHANGED_DURING_RESTORE"
            );
            let pending = concrete
                .committed
                .period
                .checked_next()
                .context("PRODUCTION_COMMITTED_PERIOD_OVERFLOW")?;
            {
                let capture = final_chain.capture_native_predecessor(
                    pending,
                    NativePredecessorLimits {
                        max_retained_source_bytes: NATIVE_SOURCE_LIMIT,
                    },
                )?;
                let NativePredecessorCapture::Ready(capture) = capture else {
                    bail!("PRODUCTION_NATIVE_PREDECESSOR_UNAVAILABLE");
                };
                ensure!(
                    capture.committed_identity() == concrete.committed
                        && capture.pairing_identity() == concrete.identity
                        && capture.pairing_storage_genesis() == bootstrap.storage_genesis_hash.0,
                    "PRODUCTION_NATIVE_PREDECESSOR_MISMATCH"
                );
            }
            QualifiedExisting {
                final_chain,
                configuration,
                production_configuration,
                concrete,
                schedule,
            }
        };
        bootstrap.final_chain.state_api_committed_period =
            qualified.concrete.committed.period.as_u64();
        bootstrap.final_chain.state_api_committed_root =
            H256(qualified.concrete.committed.state_root);
        let source = Arc::new(ApplicationScopeSource::new(
            owner,
            qualified.schedule,
            Arc::clone(&storage),
            concrete_state,
            admission,
            bootstrap.consensus.pbft.cornus_activation_period,
        ));
        let signing_addresses: Vec<_> = bootstrap
            .consensus
            .signing_identities
            .iter()
            .map(|identity| identity.address)
            .collect();
        let transition_policy = transition_preparation::TransitionPolicy::new(&bootstrap)?;
        let core = {
            // A complete existing restore needs no default, repair, or normalization write.
            let _read = source.read()?;
            check_existing_sources(&bootstrap, &storage, &qualified.concrete)?;
            let core = ConsensusApplication::restore_composed(
                storage,
                qualified.final_chain,
                bootstrap.consensus,
                bootstrap.final_chain.bridge_contract_address,
                Ok(qualified.configuration),
                ApplicationComposition::Production(Arc::clone(&source)),
            )
            .context("PRODUCTION_EXISTING_RESTORE_UNAVAILABLE")?;
            core.pbft.check_restored_live_votes(&core.final_chain)?;
            core.dag_transaction
                .transaction_recover_non_finalized_read_only()?;
            core
        };
        {
            let _operation = source.mutation()?;
            let startup = crate::consensus_application_startup::prepare_consensus_startup(
                &core.pbft,
                &core.dag_transaction,
                &core.final_chain,
                &signing_addresses,
            )?;
            ensure!(
                startup.finalizations.is_empty(),
                "PRODUCTION_STARTUP_EXECUTION_REQUIRED"
            );
            ensure!(
                core.pbft.finalization_ready(&core.final_chain)?,
                "CONSENSUS_STARTUP_FINALIZATION_NOT_READY"
            );
            crate::consensus_application_startup::hydrate_recently_finalized_transactions(
                &startup,
                &core.dag_transaction,
            )?;
            ensure!(
                read_committed_identity(&core.storage)? == qualified.concrete.committed,
                "PRODUCTION_STARTUP_PREDECESSOR_CHANGED"
            );
            if let Some(persisted) = &startup.persisted_pillar_vote {
                let anchor = core.pbft.current_pillar_block_rlp()?;
                if !anchor.is_empty() {
                    use rustaxa_types::{PillarBlock, PillarVote};
                    let anchor = PillarBlock::decode_rlp(&anchor)?;
                    let vote = PillarVote::decode_rlp(&persisted.vote_rlp)?;
                    if vote.block_hash == anchor.hash() && persisted.dpos_period == anchor.period {
                        let period = anchor.period.into();
                        crate::consensus_application_startup::apply_startup_persisted_pillar_vote(
                            persisted,
                            core.final_chain
                                .dpos_eligible_vote_count(period, persisted.voter)?,
                            core.final_chain.dpos_eligible_total_vote_count(period)?,
                            &core.pbft,
                        )?;
                    }
                }
            }
            core.pbft.persist_prepared_startup_step()?;
            crate::consensus_application_startup::complete_consensus_startup(&core.pbft)?;
        }
        let query = core.consensus_query_api_for_bridge();
        ensure!(
            core.composition.is_bound_to(&source)
                && core.runtime.is_bound_to_scope(&source)
                && core.ingress.composition.is_bound_to(&source)
                && core.network_api.is_bound_to_scope(&source)
                && query.is_bound_to_scope(&source),
            "PRODUCTION_SCOPE_GRAPH_MISMATCH"
        );
        {
            let _operation = source.mutation()?;
            core.final_chain.authorize_reward_scheduler_joint_startup(
                transition_policy.epoch,
                qualified.concrete.committed.period,
            )?;
            core.final_chain
                .complete_reward_scheduler_recovery(transition_policy.epoch)?;
        }
        Ok(Self {
            core,
            source,
            predecessor: std::sync::Mutex::new(certified_publication::PublicationPredecessor::new(
                qualified.concrete,
            )),
            query,
            production_configuration: qualified.production_configuration,
            transition_policy,
        })
    }

    /// Pure configuration identity used by the sole execution factory.
    #[doc(hidden)]
    pub fn prepare_existing_schedule(
        selected: &rustaxa_native_config::SelectedProductionConfig,
        storage: &Storage,
        owner: &ApplicationOwner,
        concrete_state: &ApplicationConcreteState,
    ) -> Result<PbftExecutionSchedule> {
        let bootstrap = crate::production_bootstrap::application_bootstrap_from_selected(selected)?;
        let admission = ProductionAdmissionPolicy::from_selected(selected);
        ensure!(
            concrete_state.is_for(owner),
            "PRODUCTION_FOREIGN_CONCRETE_OWNER"
        );
        let concrete = {
            let read = owner.try_read(READ_WAIT)?;
            concrete_state.observation(&read)?
        };
        Self::prepare_existing_component_schedule(&bootstrap, storage, owner, &concrete, &admission)
    }

    pub(super) fn prepare_existing_component_schedule(
        bootstrap: &ConsensusApplicationBootstrap,
        storage: &Storage,
        owner: &ApplicationOwner,
        concrete: &ConcreteLifecycleObservation,
        admission: &ProductionAdmissionPolicy,
    ) -> Result<PbftExecutionSchedule> {
        ensure!(
            owner.is_for(storage),
            "PRODUCTION_FOREIGN_APPLICATION_OWNER"
        );
        let _read = owner.try_read(READ_WAIT)?;
        let root = check_existing_sources(bootstrap, storage, concrete)?;
        let input = &bootstrap.final_chain;
        let native = FinalChain::prepare_native_execution_configuration(
            input.block_gas_limit,
            input.genesis_timestamp,
            root,
            true,
            input.genesis_accounts.clone(),
            input.genesis_validators.clone(),
            &input.genesis_dpos,
            input.rewards.clone(),
            bootstrap.consensus.pbft.ficus_activation_period.into(),
        )?
        .fixed(CorrectionStage::Historical);
        let configuration = crate::ExecutionConfiguration::prepare(
            bootstrap.storage_genesis_hash,
            &native,
            &bootstrap.consensus,
            input.bridge_contract_address,
        )?;
        let production = ProductionConfiguration::new(&configuration, admission);
        let schedule = PbftExecutionSchedule::new(
            bootstrap.consensus.pbft.network_identity.chain_id,
            bootstrap.storage_genesis_hash.0,
            production.digest(),
            None,
        );
        certified_publication::check_rule_binding(storage, &schedule)?;
        Ok(schedule)
    }
}
