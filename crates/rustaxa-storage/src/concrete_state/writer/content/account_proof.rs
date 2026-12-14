//! Proves prior accounts with one version cursor per proof.

use std::cell::RefCell;

use rocksdb::DBRawIteratorWithThreadMode;
use rustaxa_types::validator_signals::network::transaction_batch;

use super::*;

#[derive(Default)]
pub(crate) struct PriorAccountProofs {
    identity: Option<(u64, ConcreteStateIdentity)>,
    cache: AccountProofCache,
}

impl ConcreteStateWriter {
    pub(in crate::concrete_state) fn prior_account_with_proofs(
        &self,
        address: [u8; 20],
        proofs: &mut PriorAccountProofs,
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        transaction_batch::proof(self.prior.period.as_u64(), self.prior.state_root);
        let identity = (self.writer_id, self.prior);
        if proofs.identity != Some(identity) {
            *proofs = PriorAccountProofs {
                identity: Some(identity),
                ..PriorAccountProofs::default()
            };
        }
        let store = PriorAccountStore {
            state: PreparedTrieStore {
                durable_accounts: None,
                phase_rows: None,
                writer: self,
                prepared: None,
                identity: self.prior,
                node_column: "2",
                value_column: "3",
                address: None,
            },
            versions: RefCell::default(),
        };
        let path = account_version_prefix(address);
        let result = verify_account_path(&store, path, &proofs.cache)
            .and_then(|proof| account_from_proof(proof, || store.select_version(path)));
        if result.is_err() {
            *proofs = PriorAccountProofs::default();
        }
        result
    }
}

struct PriorAccountStore<'a> {
    state: PreparedTrieStore<'a>,
    versions: RefCell<Option<DBRawIteratorWithThreadMode<'a, DB>>>,
}

impl PriorAccountStore<'_> {
    fn select_version(&self, prefix: [u8; 32]) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        let mut versions = self.versions.borrow_mut();
        let db = &self.state.writer.db;
        let cursor = match &mut *versions {
            Some(cursor) => cursor,
            slot => {
                let column = db
                    .cf_handle("3")
                    .ok_or_else(|| corrupt("value column family \"3\" is missing"))?;
                slot.insert(db.raw_iterator_cf(&column))
            }
        };
        cursor.seek_for_prev(versioned_key(prefix, self.state.identity.period));
        let Some((key, value)) = cursor.item() else {
            cursor.status().map_err(|error| {
                diagnostic_io(
                    error,
                    "history_seek_next_prior_prepared",
                    "3",
                    "versioned_value",
                )
            })?;
            return Ok(None);
        };
        if key.len() != 40 || key[..32] != prefix {
            return Ok(None);
        }
        Ok(Some(value.to_vec()))
    }
}

impl PhysicalTrieStore for PriorAccountStore<'_> {
    fn identity(&self) -> ConcreteStateIdentity {
        self.state.identity
    }

    fn node(&self, column: &str, hash: [u8; 32]) -> Result<Option<Vec<u8>>, ConcreteReadError> {
        let start = transaction_batch::node_work_start();
        let result = PhysicalTrieStore::node(&self.state, column, hash);
        transaction_batch::node_fetched(start);
        result
    }

    fn value(
        &self,
        column: &str,
        prefix: [u8; 32],
        period: FinalChainBlockNumber,
    ) -> Result<Option<SelectedVersion>, ConcreteReadError> {
        if column != self.state.value_column || period != self.state.identity.period {
            return Err(corrupt("trie proof requested an unexpected value view"));
        }
        self.select_version(prefix)
            .map(|selected| selected.map(|value| SelectedVersion { value }))
    }
}
