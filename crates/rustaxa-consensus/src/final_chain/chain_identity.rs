//! Binds committed concrete state to the authenticated FinalChain identity.

use super::*;

impl FinalChain {
    pub(crate) fn uses_imported_concrete_state(&self) -> bool {
        self.imported_state.is_some()
    }

    pub(crate) fn with_imported_state(
        mut self,
        source: rustaxa_storage::ConcreteStateReaderSource,
    ) -> Result<Self> {
        self.imported_state = Some(source);
        self.imported_concrete_reader()?;
        Ok(self)
    }

    pub(crate) fn imported_concrete_reader(
        &self,
    ) -> Result<Option<rustaxa_storage::ConcreteStateReader>> {
        let Some(source) = self.imported_state.as_ref() else {
            return Ok(None);
        };
        let head = self.committed_state_descriptor()?;
        Ok(Some(source.at_committed(
            rustaxa_types::concrete_state::ConcreteStateIdentity {
                period: head.period,
                state_root: head.state_root,
            },
        )?))
    }

    /// Derives the concrete-state chain/config identity from the persisted
    /// full-genesis configuration hash.
    ///
    /// StateAPI and Rust storage persist this value as one paired provenance
    /// identity. A database created for another full configuration therefore
    /// cannot be substituted merely because it has the same genesis header.
    pub fn concrete_chain_identity(&self) -> Result<[u8; 32], anyhow::Error> {
        let genesis = self
            .storage
            .metadata()
            .genesis_hash()?
            .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_CONCRETE_STORAGE_GENESIS_MISSING"))?;
        let genesis: [u8; 32] = genesis
            .try_into()
            .map_err(|_| anyhow::anyhow!("FINAL_CHAIN_CONCRETE_STORAGE_GENESIS_INVALID_LENGTH"))?;
        Ok(rustaxa_types::concrete_lifecycle::concrete_chain_config_identity(genesis.into()))
    }

    /// Verifies or initializes the durable pairing between native storage and
    /// the exact concrete StateAPI database observed during preflight.
    pub(crate) fn verify_or_initialize_concrete_state_pairing(
        &self,
        identity: FinalChainConcreteIdentity,
    ) -> Result<(), anyhow::Error> {
        use rlp::RlpStream;

        ensure!(
            identity.policy_version == 1,
            "FINAL_CHAIN_CONCRETE_ROOT_REBUILD_REQUIRED: unsupported paired policy"
        );
        ensure!(
            identity.database_id != [0; 32],
            "FINAL_CHAIN_CONCRETE_ROOT_REBUILD_REQUIRED: zero concrete database identity"
        );
        let chain_id = self.concrete_chain_identity()?;
        ensure!(
            identity.chain_id == chain_id,
            "FINAL_CHAIN_CONCRETE_ROOT_REBUILD_REQUIRED: concrete chain/config identity mismatch"
        );
        let storage_genesis = self
            .storage
            .metadata()
            .genesis_hash()?
            .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_CONCRETE_STORAGE_GENESIS_MISSING"))?;
        ensure!(
            storage_genesis.len() == 32,
            "FINAL_CHAIN_CONCRETE_STORAGE_GENESIS_INVALID_LENGTH"
        );

        let mut encoded = RlpStream::new_list(4);
        encoded.append(&identity.policy_version);
        encoded.append(&storage_genesis.as_slice());
        encoded.append(&identity.database_id.as_slice());
        encoded.append(&identity.chain_id.as_slice());
        let encoded = encoded.out().to_vec();
        if let Some(stored) = self.storage.final_chain().concrete_state_pairing_raw()? {
            ensure!(
                stored == encoded,
                "FINAL_CHAIN_CONCRETE_ROOT_REBUILD_REQUIRED: paired state database mismatch"
            );
            return Ok(());
        }
        ensure!(
            !self.has_external_evm_pending_publication()? && self.last_block_number()? == 0,
            "FINAL_CHAIN_CONCRETE_ROOT_REBUILD_REQUIRED: missing paired state database marker"
        );
        self.storage
            .final_chain()
            .write_concrete_state_pairing(&encoded)
            .context("FINAL_CHAIN_CONCRETE_PAIRING_WRITE_FAILED")
    }

    /// Storage key for the latest finalized block-number metadata row.
    pub(crate) const DB_META_LAST_NUMBER: u32 = 1;
    pub(super) const PBFT_BLOCK_POS_IN_PERIOD_DATA: usize = 0;
}
