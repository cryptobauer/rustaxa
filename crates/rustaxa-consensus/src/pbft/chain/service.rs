//! Coordinate the shared PBFT chain and its storage.

use super::*;

impl PbftChainService {
    /// Restores the canonical PBFT head before publishing the runtime.
    pub fn restore(storage: Arc<Storage>) -> Result<Self> {
        let restored = restore_pbft_chain_from_storage(storage.as_ref())?;
        Ok(Self {
            storage: Some(storage),
            state: Arc::new(RwLock::new(PbftChainState {
                state: PbftChain::new(restored.head)?,
                initialized_default: restored.initialized_default,
            })),
        })
    }

    /// Creates a native chain service from explicit parts.
    ///
    /// This constructor supports focused native fixtures. Storage-backed lookup
    /// methods fail with `PBFT_CHAIN_STORAGE_HANDLE_MISSING` when `storage` is
    /// absent; production construction supplies application-owned storage.
    pub fn from_parts(
        storage: Option<Arc<Storage>>,
        head: PbftChainHead,
        initialized_default: bool,
    ) -> Result<Self> {
        Ok(Self {
            storage,
            state: Arc::new(RwLock::new(PbftChainState {
                state: PbftChain::new(head)?,
                initialized_default,
            })),
        })
    }

    /// Borrows chain state for a cross-domain PBFT operation.
    ///
    /// This internal composition accessor supports native finalization and
    /// leader selection and must not cross CXX.
    pub fn read(&self) -> LockResult<RwLockReadGuard<'_, PbftChainState>> {
        self.state.read()
    }

    /// Mutably borrows chain state for a cross-domain PBFT operation.
    pub fn write(&self) -> LockResult<RwLockWriteGuard<'_, PbftChainState>> {
        self.state.write()
    }

    /// Reports whether restore initialized the legacy default head row.
    pub fn initialized_default(&self) -> bool {
        self.state
            .read()
            .expect("PBFT chain lock poisoned")
            .initialized_default
    }

    /// Returns the current head snapshot.
    pub fn head(&self) -> PbftChainHead {
        self.state
            .read()
            .expect("PBFT chain lock poisoned")
            .state
            .head()
    }

    /// Returns the current head snapshot without panicking on lock poison.
    ///
    /// Native application pipelines use this fallible form so a poisoned
    /// sibling aborts the operation before any external effects are queued.
    pub fn try_head(&self) -> Result<PbftChainHead> {
        Ok(self
            .state
            .read()
            .map_err(|_| anyhow!("PBFT_CHAIN_SERVICE_LOCK_POISONED"))?
            .state
            .head())
    }

    /// Samples the chain head and optional legacy persisted-head projection under one read lock.
    ///
    /// `increments_non_empty_size` set to `Some` projects the candidate payload from the same
    /// snapshot returned as the first tuple element. `None` returns an empty payload for duplicate
    /// finalization. Lock poison and projection overflow are returned without partial output.
    pub fn finalization_snapshot(
        &self,
        block_hash: H256,
        increments_non_empty_size: Option<bool>,
    ) -> Result<(PbftChainHead, Vec<u8>)> {
        let state = self
            .state
            .read()
            .map_err(|_| anyhow!("PBFT_CHAIN_SERVICE_LOCK_POISONED"))?;
        let head = state.state.head();
        let payload = match increments_non_empty_size {
            Some(increments) => legacy_head_json(
                state
                    .state
                    .project_legacy_json_head(block_hash, increments)?,
            )
            .into_bytes(),
            None => Vec::new(),
        };
        Ok((head, payload))
    }

    /// Applies one in-memory accepted-block head transition.
    pub fn update(&self, block_hash: H256, anchor_hash: H256) -> Result<PbftChainHead> {
        self.state
            .write()
            .expect("PBFT chain lock poisoned")
            .state
            .update(block_hash, anchor_hash)
    }

    /// Checks whether the runtime-owned storage contains a finalized block.
    pub fn block_exists(&self, block_hash: H256) -> Result<bool> {
        pbft_block_exists_in_storage(self.storage()?, block_hash)
    }

    /// Loads one canonical finalized PBFT block payload from runtime storage.
    pub fn block_rlp(&self, block_hash: H256) -> Result<PbftBlockStorageLookup> {
        load_pbft_block_from_storage(self.storage()?, block_hash)
    }

    /// Validates whether a candidate period/previous hash extends the head.
    pub fn validate_block(&self, period: u64, prev_hash: H256) -> PbftBlockValidation {
        self.state
            .read()
            .expect("PBFT chain lock poisoned")
            .state
            .validate_next_block(period, prev_hash)
    }

    /// Fallibly validates whether a candidate extends the current PBFT head.
    ///
    /// The result matches [`Self::validate_block`], but lock poison is returned
    /// as `PBFT_CHAIN_SERVICE_LOCK_POISONED` so native application pipelines can
    /// abort without unwinding across an FFI boundary. Validation holds only the
    /// sibling read lock and performs no mutation.
    pub fn try_validate_block(&self, period: u64, prev_hash: H256) -> Result<PbftBlockValidation> {
        Ok(self
            .state
            .read()
            .map_err(|_| anyhow!("PBFT_CHAIN_SERVICE_LOCK_POISONED"))?
            .state
            .validate_next_block(period, prev_hash))
    }

    pub(super) fn storage(&self) -> Result<&Storage> {
        self.storage
            .as_deref()
            .ok_or_else(|| anyhow!("PBFT_CHAIN_STORAGE_HANDLE_MISSING"))
    }
}
