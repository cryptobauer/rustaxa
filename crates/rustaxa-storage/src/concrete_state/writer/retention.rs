//! Selection of physical nodes reachable from the final prepared roots.

use super::*;

impl ConcreteStateWriter {
    pub(in crate::concrete_state) fn retain_final_trie_nodes(
        &self,
        prepared: &mut PreparedConcreteState,
        limits: super::super::reader::ConcreteStorageInventoryLimits,
    ) -> Result<(), super::super::reader::ConcreteStorageInventoryError> {
        use super::super::reader::ConcreteStorageInventoryError as Error;
        self.validate_prepared(prepared).map_err(Error::Read)?;
        let account_store = PreparedTrieStore {
            durable_accounts: None,
            phase_rows: None,
            writer: self,
            prepared: Some(prepared),
            identity: prepared.next,
            node_column: "2",
            value_column: "3",
            address: None,
        };
        let accounts = inventory_account_trie(
            &account_store,
            prepared.next.state_root,
            |path| path,
            InventoryLimits {
                max_nodes: limits.max_nodes,
                max_leaves: limits.max_leaves,
                max_value_bytes: limits.max_value_bytes,
            },
        )
        .map_err(super::super::reader::map_inventory_error)?;
        let mut nodes = accounts.nodes_visited;
        let mut leaves = accounts.entries.len() as u64;
        let mut bytes = accounts.value_bytes;
        let mut storage_nodes = BTreeSet::new();
        for address in &prepared.storage_owners {
            let account_path = account_version_prefix(*address);
            let root = match accounts
                .entries
                .binary_search_by_key(&account_path, |(path, _)| *path)
            {
                Ok(index) => {
                    decode_physical_account(&accounts.entries[index].1)
                        .map_err(Error::Read)?
                        .account
                        .storage_root
                }
                Err(_) => None,
            };
            let Some(root) = root else {
                continue;
            };
            let store = PreparedTrieStore {
                durable_accounts: None,
                phase_rows: None,
                writer: self,
                prepared: Some(prepared),
                identity: prepared.next,
                node_column: "4",
                value_column: "5",
                address: Some(*address),
            };
            let remaining = InventoryLimits {
                max_nodes: limits.max_nodes - nodes,
                max_leaves: limits.max_leaves - leaves,
                max_value_bytes: limits.max_value_bytes - bytes,
            };
            let inventory = inventory_touched_storage_trie(
                &store,
                root,
                |path| storage_prefix_for_path(*address, path),
                remaining,
            )
            .map_err(|error| {
                match super::super::reader::map_inventory_error(error) {
                    Error::LimitExceeded {
                        resource, required, ..
                    } => {
                        use super::super::reader::ConcreteStorageInventoryResource as Resource;
                        let (limit, used) = match resource {
                            Resource::Nodes => (limits.max_nodes, nodes),
                            Resource::Leaves => (limits.max_leaves, leaves),
                            Resource::ValueBytes => (limits.max_value_bytes, bytes),
                        };
                        Error::LimitExceeded {
                            resource,
                            limit,
                            required: used.saturating_add(required),
                        }
                    }
                    other => other,
                }
            })?;
            nodes += inventory.nodes_visited;
            leaves += inventory.entries.len() as u64;
            bytes += inventory.value_bytes;
            storage_nodes.extend(inventory.hashed_nodes);
        }
        prepared.rows.retain(|row, _| {
            let nodes = match row.column {
                "2" => &accounts.hashed_nodes,
                "4" => &storage_nodes,
                _ => return true,
            };
            <[u8; 32]>::try_from(row.key.as_slice()).is_ok_and(|key| nodes.contains(&key))
        });
        Ok(())
    }

    #[cfg(test)]
    pub(in crate::concrete_state) fn test_account_and_storage_node_counts(
        &self,
        prepared: &PreparedConcreteState,
        address: [u8; 20],
    ) -> (u64, u64) {
        let limits = InventoryLimits {
            max_nodes: 100_000,
            max_leaves: 100_000,
            max_value_bytes: 10_000_000,
        };
        let accounts = inventory_account_trie(
            &PreparedTrieStore {
                durable_accounts: None,
                phase_rows: None,
                writer: self,
                prepared: Some(prepared),
                identity: prepared.next,
                node_column: "2",
                value_column: "3",
                address: None,
            },
            prepared.next.state_root,
            |path| path,
            limits,
        )
        .unwrap();
        let path = account_version_prefix(address);
        let index = accounts
            .entries
            .binary_search_by_key(&path, |(path, _)| *path)
            .unwrap();
        let root = decode_physical_account(&accounts.entries[index].1)
            .unwrap()
            .account
            .storage_root
            .unwrap();
        let storage = inventory_touched_storage_trie(
            &PreparedTrieStore {
                durable_accounts: None,
                phase_rows: None,
                writer: self,
                prepared: Some(prepared),
                identity: prepared.next,
                node_column: "4",
                value_column: "5",
                address: Some(address),
            },
            root,
            |path| storage_prefix_for_path(address, path),
            limits,
        )
        .unwrap();
        (accounts.nodes_visited, storage.nodes_visited)
    }
}
