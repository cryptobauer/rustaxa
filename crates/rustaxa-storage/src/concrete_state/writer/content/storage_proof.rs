//! Check storage paths against prepared and prior state.

use super::*;

impl ConcreteStateWriter {
    pub(in crate::concrete_state::writer) fn verify_prepared_storage_path(
        &self,
        prepared: &PreparedConcreteState,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteStoragePath, ConcreteReadError> {
        let root = match self.prepared_account(prepared, address)? {
            ConcreteRead::Present(record) => record.account.storage_root,
            ConcreteRead::Absent | ConcreteRead::Tombstone => {
                return Ok(ConcreteStoragePath::NonMember);
            }
        };
        let Some(root) = root else {
            return Ok(ConcreteStoragePath::NonMember);
        };
        let store = PreparedTrieStore {
            durable_accounts: None,
            phase_rows: None,
            writer: self,
            prepared: Some(prepared),
            identity: prepared.next,
            node_column: "4",
            value_column: "5",
            address: Some(address),
        };
        let path = storage_trie_path(key);
        match verify_path(
            &store,
            root,
            path,
            "4",
            "5",
            |path| storage_prefix_for_path(address, path),
            TrieSchema::Storage,
        )? {
            PathProof::NonMember => Ok(ConcreteStoragePath::NonMember),
            PathProof::Member(proved) => {
                let selected = store.value_for_prefix(storage_prefix_for_path(address, path))?;
                if selected.as_deref() != Some(proved.as_slice()) {
                    return Err(corrupt(
                        "prepared storage trie member differs from its physical version",
                    ));
                }
                Ok(ConcreteStoragePath::Member(proved))
            }
        }
    }

    pub(in crate::concrete_state::writer) fn prior_storage_remaining(
        &self,
        address: [u8; 20],
        deleted: &[ConcreteStorageKey],
    ) -> Result<bool, ConcreteReadError> {
        let ConcreteRead::Present(record) = self.verified_account(None, address)? else {
            return Ok(false);
        };
        let Some(root) = record.account.storage_root else {
            return Ok(false);
        };
        let store = PreparedTrieStore {
            durable_accounts: None,
            phase_rows: None,
            writer: self,
            prepared: None,
            identity: self.prior,
            node_column: "4",
            value_column: "5",
            address: Some(address),
        };
        let mut trie = IncrementalTrie::new(&store, "4", TrieSchema::Storage, root);
        for key in deleted {
            trie.delete(storage_trie_path(*key))?;
        }
        Ok(trie.commit()?.root != empty_trie_root())
    }

    pub(in crate::concrete_state) fn verify_prior_storage_path(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteStoragePath, ConcreteReadError> {
        let root = match ConcreteStateRead::account(self, address)? {
            ConcreteRead::Present(record) => record.account.storage_root,
            ConcreteRead::Absent | ConcreteRead::Tombstone => {
                return Ok(ConcreteStoragePath::NonMember);
            }
        };
        let Some(root) = root else {
            return Ok(ConcreteStoragePath::NonMember);
        };
        let store = PreparedTrieStore {
            durable_accounts: None,
            phase_rows: None,
            writer: self,
            prepared: None,
            identity: self.prior,
            node_column: "4",
            value_column: "5",
            address: Some(address),
        };
        let path = storage_trie_path(key);
        match verify_path(
            &store,
            root,
            path,
            "4",
            "5",
            |path| storage_prefix_for_path(address, path),
            TrieSchema::Storage,
        )? {
            PathProof::NonMember => Ok(ConcreteStoragePath::NonMember),
            PathProof::Member(proved) => {
                let selected = store.value_for_prefix(storage_prefix_for_path(address, path))?;
                if selected.as_deref() != Some(proved.as_slice()) {
                    return Err(corrupt(
                        "prior storage trie member differs from its physical version",
                    ));
                }
                Ok(ConcreteStoragePath::Member(proved))
            }
        }
    }
}
