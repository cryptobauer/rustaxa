//! Reads and inventories at explicitly retained concrete state roots.

use super::*;

impl ConcreteStateReader {
    /// Converts a reader at the committed descriptor into a proof reader for one
    /// additional finalized identity while keeping the same database open.
    pub fn into_retained_checkpoint(
        self,
        requested: ConcreteStateIdentity,
    ) -> Result<ConcreteCheckpointReaders, ConcreteReadError> {
        if requested.period > self.identity.period {
            return Err(ConcreteReadError::FuturePeriod {
                requested: requested.period,
                committed: self.identity.period,
            });
        }
        if requested.period == self.identity.period && requested != self.identity {
            return Err(ConcreteReadError::IdentityMismatch {
                expected: requested,
                observed: self.identity,
            });
        }
        let durable = current_identity(&self.db)?;
        let retained = std::iter::once(durable).chain((requested != durable).then_some(requested));
        ConcreteCheckpointReaders::from_owner(self.db, durable, retained)
    }
}

/// One read-only concrete database shared by an explicit set of retained identities.
///
/// Construction pins the durable descriptor independently from the caller's retained
/// roots and authenticates every supplied root before returning. Point reads require an
/// exact listed period/root pair. The handle does not discover a retention range, cache
/// account absence across roots, create database state, or expose mutation/publication
/// authority. Root traversal proves that supplied bytes are accessible and internally
/// consistent; the application remains responsible for sourcing each historical
/// period/root pair from its authoritative finalized header.
pub struct ConcreteCheckpointReaders {
    db: ReadOwner,
    committed: ConcreteStateIdentity,
    retained: BTreeMap<FinalChainBlockNumber, ConcreteStateIdentity>,
}

impl ConcreteCheckpointReaders {
    /// Opens one existing database read-only for exact caller-authorized identities.
    /// No writable owner may be open for this path while this reader exists.
    ///
    /// `committed` must equal the durable descriptor. `retained` must contain that exact
    /// identity, may contain older identities, and must not repeat a period. Each root is
    /// authenticated through a deterministic account path during construction, so even an
    /// empty later workload cannot turn an injected root into a retention claim.
    pub fn open_read_only(
        path: impl AsRef<Path>,
        committed: ConcreteStateIdentity,
        retained: impl IntoIterator<Item = ConcreteStateIdentity>,
    ) -> Result<Self, ConcreteReadError> {
        let db = ReadOwner::Offline(open_database_read_only(path.as_ref())?);
        Self::from_owner(db, committed, retained)
    }

    pub(in crate::concrete_state) fn from_owner(
        db: ReadOwner,
        committed: ConcreteStateIdentity,
        retained: impl IntoIterator<Item = ConcreteStateIdentity>,
    ) -> Result<Self, ConcreteReadError> {
        let observed = current_identity(&db)?;
        if committed.period.as_u64() > observed.period.as_u64() {
            return Err(ConcreteReadError::FuturePeriod {
                requested: committed.period,
                committed: observed.period,
            });
        }
        if committed != observed {
            return Err(ConcreteReadError::IdentityMismatch {
                expected: committed,
                observed,
            });
        }

        let mut identities = BTreeMap::new();
        for identity in retained {
            if identity.period.as_u64() > committed.period.as_u64() {
                return Err(ConcreteReadError::FuturePeriod {
                    requested: identity.period,
                    committed: committed.period,
                });
            }
            if let Some(previous) = identities.insert(identity.period, identity) {
                return Err(ConcreteReadError::Corrupt(format!(
                    "duplicate retained concrete period {} (roots equal: {})",
                    identity.period.as_u64(),
                    previous.state_root == identity.state_root,
                )));
            }
        }
        if identities.get(&committed.period) != Some(&committed) {
            return Err(ConcreteReadError::Corrupt(
                "retained concrete identities do not include the durable descriptor".into(),
            ));
        }
        for identity in identities.values().copied() {
            let pinned = PinnedDatabase { db: &db, identity };
            read_account(&pinned, [0; 20]).inspect_err(|e| {
                diagnostic_error(
                    e,
                    "root_authentication",
                    "unavailable",
                    "root_authentication",
                    format_args!("{e:?}"),
                );
            })?;
        }

        Ok(Self {
            db,
            committed,
            retained: identities,
        })
    }

    /// Returns the exact descriptor independently observed when the handle opened.
    pub fn committed_identity(&self) -> ConcreteStateIdentity {
        self.committed
    }

    /// Returns the exact authenticated identities accepted at construction in period order.
    pub fn retained_identities(&self) -> Vec<ConcreteStateIdentity> {
        self.retained.values().copied().collect()
    }

    /// Reads one account at an exact retained identity.
    pub fn account_at(
        &self,
        identity: ConcreteStateIdentity,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        let pinned = self.pinned(identity)?;
        read_account(&pinned, address)
    }

    /// Reads one selected physical storage value at an exact retained identity.
    ///
    /// As with [`ConcreteStateRead::storage`], callers that need logical membership must
    /// separately call [`Self::verify_storage_path_at`].
    pub fn storage_at(
        &self,
        identity: ConcreteStateIdentity,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        let pinned = self.pinned(identity)?;
        read_storage(&pinned, address, key)
    }

    /// Authenticates one logical storage path at an exact retained identity.
    pub fn verify_storage_path_at(
        &self,
        identity: ConcreteStateIdentity,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteStoragePath, ConcreteReadError> {
        let pinned = self.pinned(identity)?;
        verify_storage_path(&pinned, address, key)
    }

    /// Reads immutable code while requiring an exact retained identity selection.
    ///
    /// Code rows are unversioned; the identity requirement prevents a caller from using
    /// this handle as an unbound database reader. Semantic reachability still comes from
    /// an account read at the same identity.
    pub fn code_at(
        &self,
        identity: ConcreteStateIdentity,
        code_hash: [u8; 32],
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        self.pinned(identity)?;
        read_code(&self.db, identity, code_hash)
    }

    /// Returns every authenticated live storage leaf for one account and exact identity.
    ///
    /// Account absence and tombstones remain distinct in [`ConcreteRead`]. Only complete
    /// inventories are returned; reaching a resource ceiling or missing any referenced node
    /// or selected value is an error.
    pub fn storage_inventory_at(
        &self,
        identity: ConcreteStateIdentity,
        address: [u8; 20],
        limits: ConcreteStorageInventoryLimits,
    ) -> Result<ConcreteRead<ConcreteStorageInventory>, ConcreteStorageInventoryError> {
        let pinned = self
            .pinned(identity)
            .map_err(ConcreteStorageInventoryError::Read)?;
        storage_inventory(&pinned, address, limits)
    }

    fn pinned(
        &self,
        identity: ConcreteStateIdentity,
    ) -> Result<PinnedDatabase<'_>, ConcreteReadError> {
        if self.retained.get(&identity.period) != Some(&identity) {
            return Err(ConcreteReadError::HistoryUnavailable(identity));
        }
        Ok(PinnedDatabase {
            db: &self.db,
            identity,
        })
    }
}

fn storage_inventory<S: PhysicalTrieStore>(
    store: &S,
    address: [u8; 20],
    limits: ConcreteStorageInventoryLimits,
) -> Result<ConcreteRead<ConcreteStorageInventory>, ConcreteStorageInventoryError> {
    let record = match read_account(store, address).map_err(ConcreteStorageInventoryError::Read)? {
        ConcreteRead::Present(record) => record,
        ConcreteRead::Absent => return Ok(ConcreteRead::Absent),
        ConcreteRead::Tombstone => return Ok(ConcreteRead::Tombstone),
    };
    let Some(root) = record.account.storage_root else {
        return Ok(ConcreteRead::Present(ConcreteStorageInventory {
            identity: store.identity(),
            address,
            storage_root: None,
            nodes_visited: 0,
            value_bytes: 0,
            entries: Vec::new(),
        }));
    };
    let inventory = inventory_storage_trie(
        store,
        root,
        |leaf_path| storage_prefix_for_path(address, leaf_path),
        InventoryLimits {
            max_nodes: limits.max_nodes,
            max_leaves: limits.max_leaves,
            max_value_bytes: limits.max_value_bytes,
        },
    )
    .map_err(map_inventory_error)?;
    Ok(ConcreteRead::Present(ConcreteStorageInventory {
        identity: store.identity(),
        address,
        storage_root: Some(root),
        nodes_visited: inventory.nodes_visited,
        value_bytes: inventory.value_bytes,
        entries: inventory
            .entries
            .into_iter()
            .map(|(hashed_path, value)| ConcreteStorageInventoryEntry { hashed_path, value })
            .collect(),
    }))
}

struct PinnedDatabase<'a> {
    db: &'a ReadOwner,
    identity: ConcreteStateIdentity,
}

impl PhysicalTrieStore for PinnedDatabase<'_> {
    fn identity(&self) -> ConcreteStateIdentity {
        self.identity
    }

    fn node(&self, column: &str, hash: [u8; 32]) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        self.db.get_cf(column, hash, "node_get", "trie_node")
    }

    fn value(
        &self,
        column: &str,
        prefix: [u8; 32],
        period: FinalChainBlockNumber,
    ) -> Result<Option<SelectedVersion>, ConcreteReadError> {
        selected_version(self.db, column, prefix, period)
    }
}

#[cfg(feature = "production_integration_test")]
impl ConcreteCheckpointReaders {
    /// Authenticates the database head and both historical roots for a read-only replay.
    pub fn historical_replay_fixture(
        path: &Path,
        head: ConcreteStateIdentity,
        parent: ConcreteStateIdentity,
        delayed: ConcreteStateIdentity,
    ) -> Result<(ConcreteStateReaderSource, Self), ConcreteReadError> {
        if delayed.period > parent.period {
            return Err(ConcreteReadError::FuturePeriod {
                requested: delayed.period,
                committed: parent.period,
            });
        }
        let db = Arc::new(open_database_read_only(path)?);
        let mut roots = vec![head];
        for identity in [parent, delayed] {
            if !roots.contains(&identity) {
                roots.push(identity);
            }
        }
        let mut checkpoints = Self::from_owner(ReadOwner::snapshot(db.clone())?, head, roots)?;
        // The fixture reports the authenticated parent as the head of its scratch FinalChain.
        checkpoints
            .retained
            .retain(|_, id| *id == parent || *id == delayed);
        checkpoints.committed = parent;
        let source = ConcreteStateReaderSource::new(db).for_recovery(parent, head, None);
        Ok((source, checkpoints))
    }
}
