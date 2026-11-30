//! Initializes durable metadata and restores the consensus service composition.

use super::*;

/// Consumed native bootstrap for one complete consensus application.
///
/// Bootstrap opens exactly one RocksDB-backed [`Storage`] from `storage_path`,
/// validates or initializes the requested schema version, initializes the
/// genesis hash only when absent and then verifies it exactly, constructs
/// FinalChain, and restores the DAG and PBFT graphs. The value is consumed so
/// configuration vectors cannot be reused to construct a competing root.
/// Any error returns no application, although successfully committed bootstrap
/// metadata remains durable and idempotent for a later retry.
#[derive(Debug)]
pub struct ConsensusApplicationBootstrap {
    /// Node data directory from which the native storage `db/` is opened.
    pub storage_path: PathBuf,
    /// Expected durable database major version; zero is reserved for uninitialized storage.
    pub schema_major: u32,
    /// Expected durable database minor version within `schema_major`.
    pub schema_minor: u32,
    /// Exact full-genesis identity persisted for fresh storage and verified on restart.
    pub storage_genesis_hash: H256,
    /// Native FinalChain construction input.
    pub final_chain: ConsensusFinalChainConfig,
    /// Native DAG/transaction/sortition and PBFT restoration input.
    pub consensus: ConsensusApplicationConfig,
}

impl ConsensusApplicationBootstrap {
    /// Opens storage and constructs one fully restored native application root.
    ///
    /// Existing nonzero schema majors must equal `schema_major`; same-major
    /// minor mismatches fail closed because legacy schema migrations are not a
    /// native bootstrap responsibility. Fresh storage atomically receives both values. Genesis is write-once and
    /// is compared byte-for-byte after the conditional write. The DAG service's
    /// distinct genesis-block hash remains part of its own configuration; it is
    /// intentionally not substituted for the full genesis-configuration identity.
    pub fn bootstrap(self) -> Result<ConsensusApplication> {
        if self.schema_major == 0 {
            bail!("CONSENSUS_APPLICATION_SCHEMA_MAJOR_ZERO");
        }
        let storage = Arc::new(
            Storage::new(Config::new(self.storage_path.clone()))
                .context("CONSENSUS_APPLICATION_STORAGE_OPEN_FAILED")?,
        );
        self.restore_open_storage(storage)
    }

    pub(super) fn restore_open_storage(
        self,
        storage: Arc<Storage>,
    ) -> Result<ConsensusApplication> {
        if self.schema_major == 0 {
            bail!("CONSENSUS_APPLICATION_SCHEMA_MAJOR_ZERO");
        }
        initialize_schema_version(&storage, self.schema_major, self.schema_minor)?;
        initialize_and_verify_genesis(&storage, self.storage_genesis_hash)?;
        initialize_concrete_root_policy(&storage, self.storage_genesis_hash)?;

        let bridge_contract_address = self.final_chain.bridge_contract_address;
        let genesis_state_root = match storage.final_chain().block_header_raw(0)? {
            Some(header) => {
                StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&header))?
                    .state_root
            }
            None if self.final_chain.state_api_committed_period == 0 => {
                self.final_chain.state_api_committed_root
            }
            None => {
                bail!(
                    "FINAL_CHAIN_CONCRETE_ROOT_REBUILD_REQUIRED: empty FinalChain with StateAPI at period {}",
                    self.final_chain.state_api_committed_period
                )
            }
        };
        // Both siblings use the same immutable fork policy already carried by
        // the native bootstrap; no duplicate bridge/config authority is needed.
        let final_chain = Arc::new(
            FinalChain::new_with_genesis_state_root_and_ficus_activation(
                storage.clone(),
                self.final_chain.block_gas_limit,
                self.final_chain.genesis_timestamp,
                genesis_state_root,
                true,
                self.final_chain.genesis_accounts,
                self.final_chain.genesis_validators,
                self.final_chain.genesis_dpos,
                self.final_chain.rewards,
                self.consensus.pbft.ficus_activation_period.into(),
            )
            .context("CONSENSUS_APPLICATION_FINAL_CHAIN_RESTORE_FAILED")?,
        );

        let execution_configuration =
            crate::execution_configuration::ExecutionConfiguration::capture(
                storage.as_ref(),
                self.storage_genesis_hash,
                final_chain.as_ref(),
                &self.consensus,
                bridge_contract_address,
            );
        ConsensusApplication::restore_with_final_chain(
            storage,
            final_chain,
            self.consensus,
            bridge_contract_address,
            execution_configuration,
        )
    }
}

/// Initializes the concrete-root marker only for an empty FinalChain.
///
/// Markerless databases that already contain finalized headers predate the
/// concrete-root policy and are rejected. Their consensus-visible hashes must
/// be rebuilt or resynchronized as a pair with `state_db`; they are never
/// rewritten in place.
fn initialize_concrete_root_policy(storage: &Storage, storage_genesis_hash: H256) -> Result<()> {
    let stored = storage
        .metadata()
        .status_field(StatusField::FinalChainRootPolicy as u8)
        .context("FINAL_CHAIN_CONCRETE_ROOT_POLICY_READ_FAILED")?;
    if stored != 0 && stored != FINAL_CHAIN_CONCRETE_ROOT_POLICY_V1 {
        bail!(
            "FINAL_CHAIN_CONCRETE_ROOT_REBUILD_REQUIRED: unsupported concrete-root policy {stored}"
        );
    }
    if stored == 0 {
        if storage.final_chain().block_header_raw(0)?.is_some()
            || storage
                .final_chain()
                .meta_value(FinalChain::DB_META_LAST_NUMBER)?
                .is_some()
        {
            bail!("FINAL_CHAIN_CONCRETE_ROOT_REBUILD_REQUIRED: markerless FinalChain history");
        }
        storage
            .metadata()
            .write_status_field(
                StatusField::FinalChainRootPolicy as u8,
                FINAL_CHAIN_CONCRETE_ROOT_POLICY_V1,
            )
            .context("FINAL_CHAIN_CONCRETE_ROOT_POLICY_WRITE_FAILED")?;
    }

    let Some(pairing) = storage.final_chain().concrete_state_pairing_raw()? else {
        if let Some(raw_last) = storage
            .final_chain()
            .meta_value(FinalChain::DB_META_LAST_NUMBER)?
        {
            ensure!(
                raw_last.len() == 8 && u64::from_le_bytes(raw_last.try_into().unwrap()) == 0,
                "FINAL_CHAIN_CONCRETE_ROOT_REBUILD_REQUIRED: missing paired state database marker"
            );
        }
        return Ok(());
    };
    let rlp = Rlp::new(&pairing);
    ensure!(
        rlp.is_list() && rlp.item_count()? == 4,
        "FINAL_CHAIN_CONCRETE_ROOT_REBUILD_REQUIRED: malformed paired state database marker"
    );
    let policy_version: u64 = rlp.val_at(0)?;
    let paired_genesis: Vec<u8> = rlp.val_at(1)?;
    let database_id: Vec<u8> = rlp.val_at(2)?;
    let chain_id: Vec<u8> = rlp.val_at(3)?;
    ensure!(
        policy_version == FINAL_CHAIN_CONCRETE_ROOT_POLICY_V1
            && paired_genesis == storage_genesis_hash.as_bytes()
            && database_id.len() == 32
            && database_id.iter().any(|byte| *byte != 0)
            && chain_id == concrete_chain_config_identity(storage_genesis_hash),
        "FINAL_CHAIN_CONCRETE_ROOT_REBUILD_REQUIRED: paired state database identity mismatch"
    );
    let mut canonical = RlpStream::new_list(4);
    canonical.append(&policy_version);
    canonical.append(&paired_genesis.as_slice());
    canonical.append(&database_id.as_slice());
    canonical.append(&chain_id.as_slice());
    ensure!(
        canonical.out().as_ref() == pairing,
        "FINAL_CHAIN_CONCRETE_ROOT_REBUILD_REQUIRED: non-canonical paired state database marker"
    );
    Ok(())
}

pub(super) fn concrete_chain_config_identity(storage_genesis_hash: H256) -> Vec<u8> {
    use tiny_keccak::{Hasher, Keccak};

    let mut hasher = Keccak::v256();
    hasher.update(b"rustaxa-final-chain-concrete-chain-identity-v1");
    hasher.update(storage_genesis_hash.as_bytes());
    let mut identity = vec![0; 32];
    hasher.finalize(&mut identity);
    identity
}

fn initialize_schema_version(
    storage: &Storage,
    expected_major: u32,
    expected_minor: u32,
) -> Result<()> {
    let stored_major = storage
        .metadata()
        .status_field(StatusField::DbMajorVersion as u8)
        .context("CONSENSUS_APPLICATION_SCHEMA_MAJOR_READ_FAILED")?;
    let stored_minor = storage
        .metadata()
        .status_field(StatusField::DbMinorVersion as u8)
        .context("CONSENSUS_APPLICATION_SCHEMA_MINOR_READ_FAILED")?;

    if stored_major != 0 && stored_major != u64::from(expected_major) {
        bail!(
            "CONSENSUS_APPLICATION_SCHEMA_MAJOR_MISMATCH: stored {stored_major}, expected {expected_major}"
        );
    }
    if stored_major == u64::from(expected_major) && stored_minor == u64::from(expected_minor) {
        return Ok(());
    }
    if stored_major != 0 {
        bail!(
            "CONSENSUS_APPLICATION_SCHEMA_MINOR_MISMATCH: stored {stored_minor}, expected {expected_minor}"
        );
    }

    let mut batch = storage.create_write_batch();
    storage.metadata().write_status_field_in_batch(
        &mut batch,
        StatusField::DbMajorVersion as u8,
        u64::from(expected_major),
    )?;
    storage.metadata().write_status_field_in_batch(
        &mut batch,
        StatusField::DbMinorVersion as u8,
        u64::from(expected_minor),
    )?;
    storage
        .commit_write_batch_with_sync(batch, true)
        .context("CONSENSUS_APPLICATION_SCHEMA_UPDATE_FAILED")
}

fn initialize_and_verify_genesis(storage: &Storage, expected: H256) -> Result<()> {
    storage
        .metadata()
        .set_genesis_hash_if_empty(expected.as_bytes())
        .context("CONSENSUS_APPLICATION_GENESIS_INITIALIZATION_FAILED")?;
    let stored = storage
        .metadata()
        .genesis_hash()
        .context("CONSENSUS_APPLICATION_GENESIS_READ_FAILED")?;
    if stored.as_deref() != Some(expected.as_bytes()) {
        bail!("CONSENSUS_APPLICATION_GENESIS_MISMATCH");
    }
    Ok(())
}

impl ConsensusApplication {
    fn restore_with_final_chain(
        storage: Arc<Storage>,
        final_chain: Arc<FinalChain>,
        config: ConsensusApplicationConfig,
        bridge_contract_address: [u8; 20],
        execution_configuration: std::result::Result<
            crate::ExecutionConfiguration,
            crate::ConfigurationUnavailable,
        >,
    ) -> Result<Self> {
        Self::restore_composed(
            storage,
            final_chain,
            config,
            bridge_contract_address,
            execution_configuration,
            production_application::ApplicationComposition::Historical,
        )
    }

    pub(super) fn restore_composed(
        storage: Arc<Storage>,
        final_chain: Arc<FinalChain>,
        config: ConsensusApplicationConfig,
        bridge_contract_address: [u8; 20],
        execution_configuration: std::result::Result<
            crate::ExecutionConfiguration,
            crate::ConfigurationUnavailable,
        >,
        composition: production_application::ApplicationComposition,
    ) -> Result<Self> {
        let transaction_policy = match &composition {
            production_application::ApplicationComposition::Historical => {
                transaction_ingress::TransactionAdmissionPolicy {
                    chain_id: config.pbft.network_identity.chain_id,
                    maximum_gas: config.maximum_transaction_gas,
                    minimum_price: config
                        .dag_transaction
                        .transaction
                        .gas_pricer_config
                        .minimum_price,
                    cornus_period: config.pbft.cornus_activation_period,
                }
            }
            production_application::ApplicationComposition::Production(source) => {
                source.transaction_policy()
            }
        };
        let (dag_transaction, max_levels_per_period) =
            DagTransactionService::restore_deferred_mapping(
                storage.clone(),
                config.dag_transaction,
            )?;
        let pbft = match &composition {
            production_application::ApplicationComposition::Historical => {
                PbftService::restore(storage.clone(), config.pbft)?
            }
            production_application::ApplicationComposition::Production(_) => {
                PbftService::restore_with_deferred_manager_step(storage.clone(), config.pbft)?
            }
        };
        dag_transaction.complete_restore_mapping(max_levels_per_period)?;
        let dag_proposers = dag_proposer_inputs(&config.signing_identities, config.dag_proposer);
        let runtime = Arc::new(
            ConsensusApplicationRuntime::new_with_proposers_and_execution(
                config.signing_identities,
                config.polling_interval_ms,
                dag_proposers,
                config.dag_proposer,
                bridge_contract_address,
                max_levels_per_period,
            )?
            .in_composition(composition.clone()),
        );
        let pbft = Arc::new(pbft);
        let dag_transaction = Arc::new(dag_transaction);
        let query = crate::ConsensusQueryApi::new_live_composed(
            Arc::clone(&storage),
            Arc::clone(&pbft),
            Arc::clone(&final_chain),
            Arc::clone(&dag_transaction),
            composition.clone(),
        );
        let ingress = Arc::new(ConsensusIngressService {
            transaction_policy,
            composition: composition.clone(),
            final_chain: Arc::clone(&final_chain),
            dag_transaction: Arc::clone(&dag_transaction),
            runtime: Arc::clone(&runtime),
        });
        let network_api = Arc::new(crate::ConsensusNetworkApi::new_composed(
            pbft.network_service(),
            Arc::clone(&pbft),
            Arc::clone(&final_chain),
            Arc::clone(&dag_transaction),
            Arc::clone(&ingress),
            query,
            composition.clone(),
        ));
        Ok(Self {
            composition,
            execution_configuration,
            storage,
            final_chain,
            pbft,
            dag_transaction,
            runtime,
            ingress,
            network_api,
        })
    }
}

fn dag_proposer_inputs(
    identities: &[SigningIdentity],
    config: DagProposerConfig,
) -> Vec<crate::dag_service::DagProposerSessionBeginInput> {
    let shards = config.total_transaction_shards.max(1);
    identities
        .iter()
        .map(|identity| {
            let max_retry_count = 20 + u64::from(identity.address[0]) % 200;
            let shard_prefix = u32::from_be_bytes([
                0,
                identity.address[0],
                identity.address[1],
                identity.address[2],
            ]);
            crate::dag_service::DagProposerSessionBeginInput {
                max_non_finalized_transactions: 1_000_000,
                dag_expiry_level_limit: 1_000,
                wallet_vrf_public_key: identity.vrf_public_key,
                proposer_address: identity.address,
                max_non_finalized_dag_blocks: 100,
                max_non_finalized_dag_blocks_low_difficulty: 5,
                max_retry_count,
                proposal_weight_limit: config.proposal_weight_limit(0),
                total_transaction_shards: shards,
                node_transaction_shard: (shard_prefix % u32::from(shards)) as u16,
                shard_period_interval: 10,
                pbft_gas_limit: config.gas_limits(0).1,
                dag_gas_limit: config.gas_limits(0).0,
                max_tips: 16,
            }
        })
        .collect()
}

impl ConsensusApplicationBootstrap {
    /// Initializes a pair of stores under an absent or empty storage directory.
    /// Builds both databases beside the destination and installs the pair with
    /// one rename. An existing nonempty directory cannot be replaced.
    pub fn initialize_fresh(mut self) -> Result<()> {
        use std::fs;
        let destination = self.storage_path.clone();
        let parent = destination
            .parent()
            .context("production storage root has no parent")?;
        match fs::symlink_metadata(&destination) {
            Ok(meta) => {
                ensure!(
                    meta.is_dir() && fs::read_dir(&destination)?.next().is_none(),
                    "PRODUCTION_STORAGE_ROOT_IN_USE"
                );
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        fs::create_dir_all(parent)?;
        let staging = tempfile::Builder::new()
            .prefix(".genesis-")
            .tempdir_in(parent)?;
        self.storage_path = staging.path().to_owned();
        let chain = concrete_chain_config_identity(self.storage_genesis_hash)
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid concrete chain identity width"))?;
        let (concrete, accounts) = FinalChain::create_genesis_checkpoint(
            &self.final_chain,
            self.consensus.pbft.ficus_activation_period.into(),
            &staging.path().join("state_db"),
            chain,
        )?;
        let observed = concrete.observation()?;
        self.final_chain.state_api_committed_root = H256(observed.committed.state_root);
        self.final_chain.state_api_committed_period = 0;
        let app = self.bootstrap()?;
        app.final_chain
            .verify_or_initialize_concrete_state_pairing(observed.identity)?;
        let store = app.storage.final_chain();
        let header = store
            .block_header_raw(0)?
            .context("missing genesis header")?;
        let hash = store
            .block_hash_by_number(0)?
            .context("missing genesis hash")?;
        let native = store
            .dpos_snapshot_raw(0)?
            .context("missing genesis DPoS snapshot")?;
        store.write_block_header_with_snapshots(
            0,
            H256::from_slice(&hash),
            &header,
            &RlpStream::new_list(0).out(),
            Some(&native),
            Some(&accounts),
        )?;
        drop(app);
        drop(concrete);
        fs::File::open(staging.path())?.sync_all()?;
        fs::rename(staging.path(), &destination)?;
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    }
}
