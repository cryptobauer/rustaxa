//! Resolve execution reads against the block overlay and its pinned predecessor.

use super::*;

impl<R: ConcreteExecutionRead> ConcreteExecutionRead for OverlayView<'_, R> {
    fn identity(&self) -> ConcreteStateIdentity {
        self.identity
    }

    fn account(&self, address: Address) -> Read<ConcreteAccountRecord> {
        self.binding.clone()?;
        if let Some(account) = self.overlay.accounts.get(&address) {
            self.overlay.account_reads.overlay_hit();
            return Ok(account.clone());
        }
        self.predecessor_account(address)
    }

    fn storage(&self, address: Address, key: ConcreteStorageKey) -> Read<Vec<u8>> {
        self.binding.clone()?;
        match self.staged_storage(address, key) {
            Some((_, value)) => Ok(value),
            None => self.prior.storage(address, key),
        }
    }

    fn native_storage(&self, address: Address, key: ConcreteStorageKey) -> Read<Vec<u8>> {
        self.binding.clone()?;
        let (member, value) = match self.staged_storage(address, key) {
            Some(slot) => slot,
            None => {
                let (member, value) = self.predecessor_storage(address, key)?;
                (member && !self.storage_was_reset(address), value)
            }
        };
        if self.prior.requires_native_storage_membership()
            && !member
            && matches!(value, ConcreteRead::Present(_))
        {
            return Err(ConcreteReadError::Corrupt(
                "Native slot differs from its authenticated storage path".into(),
            ));
        }
        Ok(value)
    }

    fn has_staged_ordinary_storage(&self, address: Address) -> bool {
        self.overlay
            .slots
            .get(&address)
            .is_some_and(|slots| slots.live != 0)
    }

    fn ordinary_storage(&self, address: Address, key: ConcreteStorageKey) -> Read<Vec<u8>> {
        self.binding.clone()?;
        match self.staged_storage(address, key) {
            Some((_, value)) => Ok(value),
            None => self
                .predecessor_storage(address, key)
                .map(|(_, value)| value),
        }
    }

    fn code(&self, code_hash: Hash) -> Read<Vec<u8>> {
        self.binding.clone()?;
        if let Some(code) = self.overlay.code.get(&code_hash) {
            self.overlay.code_reads.overlay_hit();
            return Ok(ConcreteRead::Present(code.clone()));
        }
        self.overlay
            .code_reads
            .read(code_hash, || self.prior.code(code_hash))
    }
}

impl<R: ConcreteExecutionRead> OverlayView<'_, R> {
    pub(in crate::production_transition) fn logical_account(
        &self,
        address: Address,
    ) -> Result<Vec<u8>> {
        use rustaxa_consensus::concrete_state_projection::encode_logical_transaction_account;
        self.binding.clone()?;
        let Some(account) = self.overlay.accounts.get(&address) else {
            return match self.predecessor_account(address)? {
                ConcreteRead::Present(row) => encode_logical_transaction_account(&row.physical_rlp),
                ConcreteRead::Absent | ConcreteRead::Tombstone => Ok(Vec::new()),
            };
        };
        self.overlay.account_reads.overlay_hit();
        let ConcreteRead::Present(record) = account else {
            return Ok(Vec::new());
        };
        // preserve_storage_root validates every staged record. Only an
        // empty storage field already has the logical encoding.
        let bytes = &record.physical_rlp;
        if Rlp::new(bytes).at(2)?.as_raw() == [0x80] {
            return Ok(bytes.clone());
        }
        encode_logical_transaction_account(bytes)
    }
}
