use std::collections::BTreeMap;

use rustaxa_types::concrete_state::ConcreteStateIdentity;

use super::*;

#[derive(Clone)]
struct MemoryStore {
    identity: ConcreteStateIdentity,
    nodes: BTreeMap<[u8; 32], Vec<u8>>,
    values: BTreeMap<[u8; 32], Vec<u8>>,
}

impl PhysicalTrieStore for MemoryStore {
    fn identity(&self) -> ConcreteStateIdentity {
        self.identity
    }

    fn node(&self, _column: &str, hash: [u8; 32]) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        Ok(self.nodes.get(&hash).cloned())
    }

    fn value(
        &self,
        _column: &str,
        prefix: [u8; 32],
        _period: FinalChainBlockNumber,
    ) -> Result<Option<SelectedVersion>, ConcreteReadError> {
        Ok(self
            .values
            .get(&prefix)
            .cloned()
            .map(|value| SelectedVersion { value }))
    }
}

#[test]
fn verifies_pinned_go_branch_extension_and_nonmembership_fixture() {
    // public.json node_history[2], emitted by both pinned Go references.
    let root = decode_hex_32("acde2a8675590a1f104ae5db7c4ab5ef0be55ebdd63b6b63f0aa5474fd5620dc");
    let mut store = MemoryStore {
        identity: ConcreteStateIdentity {
            period: FinalChainBlockNumber::new(1),
            state_root: root,
        },
        nodes: BTreeMap::new(),
        values: BTreeMap::new(),
    };
    for (hash, node) in [
        (
            "11eec08482c5316b7562422fade7059df9794c5b5fc0eddfe52d985f6d00b146",
            "f843a1200100000000000000000000000000000000000000000000000000000000000001a011eec08482c5316b7562422fade7059df9794c5b5fc0eddfe52d985f6d00b146",
        ),
        (
            "1b174252b29aa58b9c5446f818d6a89f1987b3502d5ec8fc0bb0807433eaaf15",
            "f89680f842a02000000000000000000000000000000000000000000000000000000000000001a0f9aa104e4c11dab9f96b33feb13e7ef0d37e8bcf2d6920172bc6d1c60392167bf842a02000000000000000000000000000000000000000000000000000000000000002a0a9d2c714abcf26a6371624afc6baf84e67dd9287f8f1408b07b99a30d5ed2b6e80808080808080808080808080",
        ),
        (
            "5469ad332e5de42c6030829cfaad5080425441be8066edfaaf63d6bf90d06150",
            "e210a01b174252b29aa58b9c5446f818d6a89f1987b3502d5ec8fc0bb0807433eaaf15",
        ),
        (
            "acde2a8675590a1f104ae5db7c4ab5ef0be55ebdd63b6b63f0aa5474fd5620dc",
            "f873a01b174252b29aa58b9c5446f818d6a89f1987b3502d5ec8fc0bb0807433eaaf158080808080808080808080808080f842a031000000000000000000000000000000000000000000000000000000000000f1a0593d9d0f1d5cc62870cc75287b06bc5c1cb3b78cc91bd783234ee39d9f6ede14",
        ),
    ] {
        store.nodes.insert(decode_hex_32(hash), decode_hex(node));
    }
    for (key, value) in [
        (
            "0100000000000000000000000000000000000000000000000000000000000001",
            "01",
        ),
        (
            "0200000000000000000000000000000000000000000000000000000000000002",
            "0000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
        ),
        (
            "f1000000000000000000000000000000000000000000000000000000000000f1",
            "03",
        ),
    ] {
        store.values.insert(decode_hex_32(key), decode_hex(value));
    }

    for key in store.values.keys().copied() {
        assert!(matches!(
            verify_path(
                &store,
                root,
                key,
                "nodes",
                "values",
                |path| path,
                TrieSchema::Storage
            ),
            Ok(PathProof::Member(_))
        ));
    }
    let missing = decode_hex_32("0300000000000000000000000000000000000000000000000000000000000003");
    assert_eq!(
        verify_path(
            &store,
            root,
            missing,
            "nodes",
            "values",
            |path| path,
            TrieSchema::Storage,
        )
        .unwrap(),
        PathProof::NonMember
    );

    let expected_entries = store
        .values
        .iter()
        .map(|(key, value)| (*key, value.clone()))
        .collect::<Vec<_>>();
    let expected_value_bytes = expected_entries
        .iter()
        .map(|(_, value)| value.len() as u64)
        .sum();
    let inventory = inventory_storage_trie(
        &store,
        root,
        |path| path,
        InventoryLimits {
            max_nodes: 32,
            max_leaves: 3,
            max_value_bytes: expected_value_bytes,
        },
    )
    .unwrap();
    let retained = inventory_touched_storage_trie(
        &store,
        root,
        |path| path,
        InventoryLimits {
            max_nodes: 32,
            max_leaves: 3,
            max_value_bytes: expected_value_bytes,
        },
    )
    .unwrap();
    assert_eq!(retained.entries, inventory.entries);
    assert_eq!(retained.nodes_visited, inventory.nodes_visited);
    assert_eq!(retained.value_bytes, inventory.value_bytes);
    assert_eq!(
        retained.hashed_nodes,
        std::collections::BTreeSet::from([
            root,
            decode_hex_32("1b174252b29aa58b9c5446f818d6a89f1987b3502d5ec8fc0bb0807433eaaf15"),
        ])
    );
    assert_eq!(inventory.entries, expected_entries);
    assert_eq!(inventory.value_bytes, expected_value_bytes);
    assert!(inventory.nodes_visited > inventory.entries.len() as u64);
    assert_eq!(
        inventory_storage_trie(
            &store,
            root,
            |path| path,
            InventoryLimits {
                max_nodes: 0,
                max_leaves: 3,
                max_value_bytes: expected_value_bytes,
            },
        ),
        Err(InventoryError::LimitExceeded {
            resource: InventoryResource::Nodes,
            limit: 0,
            required: 1,
        })
    );
    assert!(matches!(
        inventory_storage_trie(
            &store,
            root,
            |path| path,
            InventoryLimits {
                max_nodes: 32,
                max_leaves: 2,
                max_value_bytes: expected_value_bytes,
            },
        ),
        Err(InventoryError::LimitExceeded {
            resource: InventoryResource::Leaves,
            limit: 2,
            required: 3,
        })
    ));
    assert!(matches!(
        inventory_storage_trie(
            &store,
            root,
            |path| path,
            InventoryLimits {
                max_nodes: 32,
                max_leaves: 3,
                max_value_bytes: expected_value_bytes - 1,
            },
        ),
        Err(InventoryError::LimitExceeded {
            resource: InventoryResource::ValueBytes,
            limit,
            required,
        }) if limit == expected_value_bytes - 1 && required > limit
    ));

    let mut incomplete = store.clone();
    incomplete.nodes.remove(&decode_hex_32(
        "1b174252b29aa58b9c5446f818d6a89f1987b3502d5ec8fc0bb0807433eaaf15",
    ));
    assert_eq!(
        verify_path(
            &incomplete,
            root,
            decode_hex_32("0100000000000000000000000000000000000000000000000000000000000001"),
            "nodes",
            "values",
            |path| path,
            TrieSchema::Storage,
        ),
        Err(ConcreteReadError::HistoryUnavailable(store.identity))
    );
    assert_eq!(
        inventory_storage_trie(
            &incomplete,
            root,
            |path| path,
            InventoryLimits {
                max_nodes: 32,
                max_leaves: 3,
                max_value_bytes: expected_value_bytes,
            },
        ),
        Err(InventoryError::Read(ConcreteReadError::HistoryUnavailable(
            store.identity
        )))
    );
}

fn decode_hex(input: &str) -> Vec<u8> {
    assert_eq!(input.len() % 2, 0);
    (0..input.len())
        .step_by(2)
        .map(|index| {
            let digit = |value: u8| match value {
                b'0'..=b'9' => value - b'0',
                b'a'..=b'f' => value - b'a' + 10,
                _ => panic!("invalid fixture hex"),
            };
            digit(input.as_bytes()[index]) << 4 | digit(input.as_bytes()[index + 1])
        })
        .collect()
}

fn decode_hex_32(input: &str) -> [u8; 32] {
    decode_hex(input).try_into().unwrap()
}
