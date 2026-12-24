//! Opens the primary store and selects the PBFT reward cursor layout from its columns.
//! Only the creation path permits new column families.

use super::*;

impl Storage {
    /// Creates the directory and honors the configured database and column creation flags.
    pub fn new(config: Config) -> Result<Self> {
        std::fs::create_dir_all(&config.db_path).map_err(StorageError::Io)?;
        Self::open_database(config, false)
    }

    /// Opens an existing database with database and column creation disabled.
    pub fn open_existing(mut config: Config) -> Result<Self> {
        let metadata = std::fs::metadata(&config.db_path).map_err(StorageError::Io)?;
        if !metadata.is_dir() {
            return Err(StorageError::Io(std::io::Error::new(
                std::io::ErrorKind::NotADirectory,
                "existing database path is not a directory",
            ))
            .into());
        }
        config.create_if_missing = false;
        config.create_missing_column_families = false;
        Self::open_database(config, false)
    }

    /// Opens an upstream primary without creating missing data or recovery columns.
    /// Validation can inspect the read-only handle before requesting exclusive write access.
    pub fn open_taraxa(mut config: Config, read_only: bool) -> Result<Self> {
        config.create_if_missing = false;
        config.create_missing_column_families = false;
        Self::open_database(config, read_only)
    }

    /// Opens an existing store without creating any missing columns.
    pub fn open_read_only(config: Config) -> Result<Self> {
        Self::open_taraxa(config, true)
    }

    fn open_database(mut config: Config, read_only: bool) -> Result<Self> {
        // Earlier Rustaxa stores keep the reward cursor in a separate column family.
        if config.db_path.join("CURRENT").try_exists()?
            && !config
                .column_families
                .contains(&Column::FinalizedRewardVoteCursor)
            && rocksdb::DB::list_cf(&Options::default(), &config.db_path)
                .map_err(StorageError::Database)?
                .iter()
                .any(|name| name == Column::FinalizedRewardVoteCursor.name())
        {
            config
                .column_families
                .push(Column::FinalizedRewardVoteCursor);
        }
        let mut opts = Options::default();
        opts.create_if_missing(config.create_if_missing);
        opts.create_missing_column_families(config.create_missing_column_families);
        opts.set_compression_type(config.compression);
        opts.set_max_total_wal_size(config.max_total_wal_size);
        opts.set_db_write_buffer_size(config.db_write_buffer_size);
        opts.set_max_open_files(config.max_open_files);

        // These two bytewise indexes see mostly absent hashes during publication.
        // A whole-key filter uses about 1% of each memtable's write buffer.
        let mut filtered = opts.clone();
        // The filters allocate on open. Avoid premature flushes if the shared
        // budget cannot hold two default 64 MiB write buffers.
        if config.db_write_buffer_size >= 128 * 1024 * 1024 {
            filtered.set_memtable_whole_key_filtering(true);
            filtered.set_memtable_prefix_bloom_ratio(0.01);
            // Older tables can still contain a hash absent from the memtable.
            // Keep the default table format and check full keys after a match.
            let mut table = rocksdb::BlockBasedOptions::default();
            // Share the RocksDB 11.8 default cache budget across both factories.
            let cache = rocksdb::Cache::new_hyper_clock_cache(32 << 20, 0);
            table.set_block_cache(&cache);
            opts.set_block_based_table_factory(&table);
            table.set_cache_index_and_filter_blocks(true);
            table.set_bloom_filter(10.0, false);
            filtered.set_block_based_table_factory(&table);
        }
        let descriptors = || {
            config
                .column_families
                .iter()
                .map(|col| match col {
                    Column::TrxPeriod | Column::FinalChainReceiptByTrxHash => {
                        col.descriptor(&filtered)
                    }
                    _ => col.descriptor(&opts),
                })
                .collect::<Vec<_>>()
        };

        let db = if read_only {
            DBWithThreadMode::<MultiThreaded>::open_cf_descriptors_read_only(
                &opts,
                &config.db_path,
                descriptors(),
                false,
            )
        } else {
            DBWithThreadMode::<MultiThreaded>::open_cf_descriptors(
                &opts,
                &config.db_path,
                descriptors(),
            )
        }
        .map_err(StorageError::Database)?;

        let db = Arc::new(CoordinatedDatabase::new(db));
        let dag = DagRepository::new(db.clone());
        let metadata = MetadataRepository::new(db.clone());
        let period = PeriodRepository::new(db.clone());
        let pillar = PillarRepository::new(db.clone());
        let pbft = if db
            .raw
            .cf_handle(Column::FinalizedRewardVoteCursor.name())
            .is_some()
        {
            PbftRepository::new(db.clone())
        } else {
            PbftRepository::from_taraxa(db.clone())
        };
        let transaction = TransactionRepository::new(db.clone());
        let final_chain = FinalChainRepository::new(db.clone());

        Ok(Storage {
            db,
            dag,
            metadata,
            period,
            pillar,
            pbft,
            transaction,
            final_chain,
            own_verified_votes_lock: Mutex::new(()),
            extra_reward_votes_lock: Mutex::new(()),
            light_history_prune_lock: Mutex::new(()),
            extra_reward_votes_reset_generation: AtomicU64::new(0),
        })
    }
}
