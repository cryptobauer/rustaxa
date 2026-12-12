//! Exact logical primary writes for one certified, paired publication.
use super::*;
use crate::rlp_size::{data, list};
use crate::{CertifiedConcreteCommit, ConcreteStateLifecycle, PreparedConcreteTransition};
use crate::{Column, StorageWriteBatch, StoredFinalizedRewardVoteCursor};
use anyhow::{Result, ensure};
use rlp::{Rlp, RlpStream};
use rocksdb::WriteBatchIteratorCf;
use rustaxa_types::FinalChainBlockNumber;
use rustaxa_types::codec::rlp::concrete_lifecycle::{
    concrete_state_bytes_digest, decode_concrete_execution_marker,
    decode_concrete_state_provenance, decode_concrete_storage_catalog,
    encode_concrete_state_provenance,
};
use rustaxa_types::concrete_lifecycle::{
    FinalChainConcreteIdentity, FinalChainConcreteStateProvenance,
};
use rustaxa_types::concrete_state::ConcreteStateIdentity;
use std::collections::{BTreeMap, HashMap};

const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_ROWS: usize = 262_144;

#[derive(Clone, Debug, Eq, PartialEq)]
struct Row {
    column: Column,
    key: Vec<u8>,
    prior: Option<Vec<u8>>,
    next: Option<Vec<u8>>,
}

/// A bounded batch with actual predecessor values. It grants no consensus authority.
pub struct CertifiedPrimaryPlan {
    rows: Vec<Row>,
    reward_reset: Option<(Arc<()>, u64)>,
}

type PendingRows = BTreeMap<(String, Vec<u8>), (Column, Option<Vec<u8>>)>;

struct Collect {
    names: HashMap<u32, Column>,
    rows: PendingRows,
    count: usize,
    bytes: usize,
    failed: bool,
}
impl Collect {
    fn put(&mut self, id: u32, key: &[u8], value: Option<&[u8]>) {
        self.count = self.count.saturating_add(1);
        self.bytes = self
            .bytes
            .saturating_add(key.len())
            .saturating_add(value.map_or(0, <[u8]>::len));
        let Some(column) = self.names.get(&id).copied() else {
            self.failed = true;
            return;
        };
        if self.failed
            || self.count > MAX_ROWS
            || self.bytes > MAX_BYTES
            || (column == Column::Status && key == PBFT_CERTIFIED_INTENT_KEY)
        {
            self.failed = true;
            return;
        }
        self.rows.insert(
            (column.name().into(), key.to_vec()),
            (column, value.map(Vec::from)),
        );
    }
}
impl WriteBatchIteratorCf for Collect {
    fn put_cf(&mut self, id: u32, key: &[u8], value: &[u8]) {
        self.put(id, key, Some(value));
    }
    fn delete_cf(&mut self, id: u32, key: &[u8]) {
        self.put(id, key, None);
    }
    fn merge_cf(&mut self, _: u32, _: &[u8], _: &[u8]) {
        self.failed = true;
    }
}

fn encoded_row_size(name: &str, key: &[u8], prior: Option<&[u8]>, next: Option<&[u8]>) -> usize {
    let optional_size = |value: Option<&[u8]>| list(value.map_or(0, data));
    list(
        data(name.as_bytes())
            .saturating_add(data(key))
            .saturating_add(optional_size(prior))
            .saturating_add(optional_size(next)),
    )
}

fn append_optional(out: &mut RlpStream, value: &Option<Vec<u8>>) {
    out.begin_list(usize::from(value.is_some()));
    if let Some(value) = value {
        out.append(value);
    }
}
fn optional(raw: Rlp<'_>) -> Result<Option<Vec<u8>>> {
    ensure!(
        raw.is_list() && raw.item_count()? <= 1,
        "CERTIFIED_PRIMARY_OPTION"
    );
    Ok(if raw.item_count()? == 0 {
        None
    } else {
        Some(raw.val_at(0)?)
    })
}

impl CertifiedPrimaryPlan {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = RlpStream::new_list(self.rows.len());
        for row in &self.rows {
            out.begin_list(4)
                .append(&row.column.name())
                .append(&row.key);
            append_optional(&mut out, &row.prior);
            append_optional(&mut out, &row.next);
        }
        out.out().to_vec()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_BYTES, "CERTIFIED_PRIMARY_BYTES");
        let raw = Rlp::new(bytes);
        ensure!(
            raw.is_list() && raw.item_count()? <= MAX_ROWS,
            "CERTIFIED_PRIMARY_ROWS"
        );
        let mut rows = Vec::new();
        let mut previous = None;
        for raw in raw.iter() {
            ensure!(raw.item_count()? == 4, "CERTIFIED_PRIMARY_ROW");
            let name: String = raw.val_at(0)?;
            let column = Column::from_name(&name)
                .map_err(|_| anyhow::anyhow!("CERTIFIED_PRIMARY_COLUMN"))?;
            let key: Vec<u8> = raw.val_at(1)?;
            column.validate_key(&key)?;
            ensure!(
                column != Column::Status || key != PBFT_CERTIFIED_INTENT_KEY,
                "CERTIFIED_PRIMARY_RESERVED_KEY"
            );
            let order = (name, key.clone());
            ensure!(
                previous.as_ref().is_none_or(|p| p < &order),
                "CERTIFIED_PRIMARY_ORDER"
            );
            previous = Some(order);
            rows.push(Row {
                column,
                key,
                prior: optional(raw.at(2)?)?,
                next: optional(raw.at(3)?)?,
            });
        }
        let plan = Self {
            rows,
            reward_reset: None,
        };
        ensure!(plan.encode() == bytes, "CERTIFIED_PRIMARY_NONCANONICAL");
        Ok(plan)
    }

    pub(crate) fn batch(&self, storage: &Storage) -> Result<StorageWriteBatch> {
        let mut batch = storage.create_write_batch();
        for row in &self.rows {
            let prior = crate::db::DbReader::get(storage, row.column, &row.key)?;
            ensure!(
                prior.as_ref().map(|p| p.as_ref()) == row.prior.as_deref(),
                "CERTIFIED_PRIMARY_PREDECESSOR_CHANGED"
            );
            match &row.next {
                Some(value) => storage.batch_put_raw(&mut batch, row.column, &row.key, value)?,
                None => storage.batch_delete_raw(&mut batch, row.column, &row.key)?,
            }
        }
        Ok(batch)
    }
}

impl Storage {
    /// Reads a bounded durable record before an application can recover it.
    pub fn pending_certified_intent(&self) -> Result<Option<CertifiedPublicationIntent>> {
        let raw = crate::db::DbReader::get(self, Column::Status, PBFT_CERTIFIED_INTENT_KEY)?;
        raw.map(|p| CertifiedPublicationIntent::decode(p.as_ref()))
            .transpose()
    }

    /// Captures last-write semantics and exact initial values without a write.
    pub fn prepare_certified_primary(
        &self,
        batch: &StorageWriteBatch,
    ) -> Result<CertifiedPrimaryPlan> {
        ensure!(
            batch.len() <= MAX_ROWS && batch.data().len() <= MAX_BYTES,
            "CERTIFIED_PRIMARY_BATCH_LIMIT"
        );
        let mut collector = Collect {
            names: HashMap::new(),
            rows: BTreeMap::new(),
            count: 0,
            bytes: 0,
            failed: false,
        };
        struct Id(Option<u32>);
        impl WriteBatchIteratorCf for Id {
            fn put_cf(&mut self, id: u32, _: &[u8], _: &[u8]) {
                self.0 = Some(id);
            }
            fn delete_cf(&mut self, _: u32, _: &[u8]) {}
            fn merge_cf(&mut self, _: u32, _: &[u8], _: &[u8]) {}
        }
        let cursor_column = self.pbft().cursor_row().0;
        let legacy = (cursor_column == Column::FinalizedRewardVoteCursor).then_some(cursor_column);
        for column in Column::all().iter().copied().chain(legacy) {
            let mut probe = self.create_write_batch();
            self.batch_put_raw(&mut probe, column, &[0; 8], b"")?;
            let mut id = Id(None);
            probe.iterate_cf(&mut id);
            ensure!(
                collector
                    .names
                    .insert(
                        id.0.ok_or_else(|| anyhow::anyhow!("CERTIFIED_PRIMARY_CF_ID"))?,
                        column
                    )
                    .is_none(),
                "CERTIFIED_PRIMARY_DUPLICATE_CF"
            );
        }
        batch.iterate_cf(&mut collector);
        // Range deletions and unsupported records do not have iterator callbacks.
        ensure!(
            !collector.failed && collector.count == batch.len(),
            "CERTIFIED_PRIMARY_UNSUPPORTED_OPERATION"
        );
        let mut payload = 0_usize;
        let mut rows = Vec::new();
        for ((name, key), (column, next)) in collector.rows {
            let prior = crate::db::DbReader::get(self, column, &key)?;
            // Charge both nested option lists before retaining the pinned predecessor.
            let row_size = encoded_row_size(
                &name,
                &key,
                prior.as_ref().map(|p| p.as_ref()),
                next.as_deref(),
            );
            payload = payload
                .checked_add(row_size)
                .ok_or_else(|| anyhow::anyhow!("CERTIFIED_PRIMARY_SIZE_OVERFLOW"))?;
            ensure!(
                list(payload) <= MAX_BYTES,
                "CERTIFIED_PRIMARY_PRIOR_VALUE_LIMIT"
            );
            rows.push(Row {
                prior: prior.map(|p| p.as_ref().to_vec()),
                column,
                key,
                next,
            });
        }
        let plan = CertifiedPrimaryPlan {
            rows,
            reward_reset: None,
        };
        ensure!(
            plan.encode().len() <= MAX_BYTES,
            "CERTIFIED_PRIMARY_ENCODED_LIMIT"
        );
        Ok(plan)
    }
}

impl ApplicationOwner {
    /// Binds the process-local reward reset to the exact certified primary batch.
    /// Recovery decodes the durable rows and restores the cursor from storage.
    #[doc(hidden)]
    pub fn prepare_certified_primary_with_reward_reset(
        &self,
        scope: &ApplicationReadScope<'_>,
        batch: &StorageWriteBatch,
        cursor: StoredFinalizedRewardVoteCursor,
    ) -> Result<CertifiedPrimaryPlan> {
        ensure!(
            scope.matches_owner(&self.key),
            "CERTIFIED_REWARD_RESET_SCOPE"
        );
        let storage = self.storage.as_ref();
        let mut plan = storage.prepare_certified_primary(batch)?;
        let mut reset = storage.create_write_batch();
        storage
            .pbft()
            .replace_cert_votes_in_batch(&mut reset, &cursor.votes_bundle_rlp)?;
        storage
            .pbft()
            .write_finalized_reward_vote_cursor_in_batch(&mut reset, cursor)?;
        for hash in storage.pbft().extra_reward_vote_hashes()? {
            storage.batch_delete_raw(&mut reset, Column::ExtraRewardVotes, hash.as_bytes())?;
        }
        let expected = storage.prepare_certified_primary(&reset)?;
        let cursor_row = storage.pbft().cursor_row();
        let actual = plan.rows.iter().filter(|row| {
            matches!(
                row.column,
                Column::ExtraRewardVotes | Column::FinalizedRewardVoteCursor
            ) || (row.column == cursor_row.0 && row.key == cursor_row.1)
                || (row.column == Column::LatestRoundTwoTPlusOneVotes
                    && expected
                        .rows
                        .iter()
                        .any(|other| other.column == row.column && other.key == row.key))
        });
        ensure!(
            actual.eq(expected.rows.iter()),
            "CERTIFIED_REWARD_RESET_BATCH_MISMATCH"
        );
        plan.reward_reset = Some((Arc::clone(&self.key.issuer), scope.generation()));
        Ok(plan)
    }
}

/// Application evidence stored with a certified publication intent.
pub enum CertifiedPublicationBinding {
    TrieRoots(Vec<u8>),
    LogicalEffects(Vec<u8>),
}

/// Durable work written only after the application checks the full transition.
/// The record binds exact primary rows to the prior and next concrete provenance.
/// Version 1 includes both catalogs. Versions 2 and 3 use the catalog hashes
/// already present in the provenance. Version 3 requires logical effects.
/// The application supplies the independent certificate and execution authority.
pub struct CertifiedPublicationIntent {
    binding: CertifiedPublicationBinding,
    prior: FinalChainConcreteStateProvenance,
    marker: Vec<u8>,
    provenance: Vec<u8>,
    // Only v1 stores the full catalogs. Both versions authenticate them through provenance.
    legacy_catalogs: Option<(Vec<u8>, Vec<u8>)>,
    primary: CertifiedPrimaryPlan,
}

impl CertifiedPublicationIntent {
    #[cfg(feature = "production_integration_test")]
    pub fn integration_expected_primary_image(
        &self,
        mut image: crate::integration_inspection::DatabaseImage,
    ) -> Result<crate::integration_inspection::DatabaseImage> {
        for row in &self.primary.rows {
            let (_, rows) = image
                .columns
                .iter_mut()
                .find(|(name, _)| name == row.column.name())
                .ok_or_else(|| anyhow::anyhow!("CERTIFIED_TEST_COLUMN_MISSING"))?;
            let mut values: BTreeMap<_, _> = std::mem::take(rows).into_iter().collect();
            ensure!(
                values.get(&row.key) == row.prior.as_ref(),
                "CERTIFIED_TEST_PRIOR_MISMATCH"
            );
            match &row.next {
                Some(value) => {
                    values.insert(row.key.clone(), value.clone());
                }
                None => {
                    values.remove(&row.key);
                }
            }
            *rows = values.into_iter().collect();
        }
        let (_, rows) = image
            .columns
            .iter_mut()
            .find(|(name, _)| name == Column::Status.name())
            .ok_or_else(|| anyhow::anyhow!("CERTIFIED_TEST_STATUS_MISSING"))?;
        rows.retain(|(key, _)| key != PBFT_CERTIFIED_INTENT_KEY);
        image.wal_files.clear();
        Ok(image)
    }

    pub fn binding(&self) -> &[u8] {
        match &self.binding {
            CertifiedPublicationBinding::TrieRoots(raw)
            | CertifiedPublicationBinding::LogicalEffects(raw) => raw,
        }
    }

    pub fn has_logical_effects(&self) -> bool {
        matches!(self.binding, CertifiedPublicationBinding::LogicalEffects(_))
    }
    /// Returns the database and chain bound to the prior concrete provenance.
    pub fn prior_database_identity(&self) -> FinalChainConcreteIdentity {
        self.prior.identity
    }

    /// Returns the exact prior committed period and root used for recovery.
    pub fn prior_committed(&self) -> ConcreteStateIdentity {
        ConcreteStateIdentity {
            period: FinalChainBlockNumber::new(self.prior.committed_state.period),
            state_root: self.prior.committed_state.root,
        }
    }

    pub fn plan_hash(&self) -> Result<[u8; 32]> {
        Ok(decode_concrete_execution_marker(&self.marker)?.plan_hash)
    }
    /// Returns the approved projection digest from the next concrete provenance.
    pub fn projection_hash(&self) -> Result<[u8; 32]> {
        Ok(decode_concrete_state_provenance(&self.provenance)?.projection_hash)
    }

    /// Returns the digests of the exact prior and next concrete provenance.
    pub fn provenance_digests(&self) -> ([u8; 32], [u8; 32]) {
        (
            concrete_state_bytes_digest(&encode_concrete_state_provenance(&self.prior)),
            concrete_state_bytes_digest(&self.provenance),
        )
    }

    pub fn next_identity(&self) -> Result<ConcreteStateIdentity> {
        let p = decode_concrete_state_provenance(&self.provenance)?;
        Ok(ConcreteStateIdentity {
            period: FinalChainBlockNumber::new(p.committed_state.period),
            state_root: p.committed_state.root,
        })
    }
    /// Reconstructs the exact durable bytes, including the input format version.
    pub fn encode(&self) -> Vec<u8> {
        let legacy = self.legacy_catalogs.as_ref();
        let mut out = RlpStream::new_list(if legacy.is_some() { 8 } else { 6 });
        let version = match (legacy, self.has_logical_effects()) {
            (Some(_), _) => 1_u8,
            (None, false) => 2_u8,
            (None, true) => 3_u8,
        };
        out.append(&version)
            .append(&self.binding())
            .append(&encode_concrete_state_provenance(&self.prior));
        if let Some((prior, _)) = legacy {
            out.append(prior);
        }
        out.append(&self.marker).append(&self.provenance);
        if let Some((_, next)) = legacy {
            out.append(next);
        }
        out.append(&self.primary.encode());
        out.out().to_vec()
    }

    /// Accepts canonical v1, v2 and v3 records of at most 32 MiB. Checks the
    /// concrete transition lineage and every primary operation before recovery.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_BYTES, "CERTIFIED_INTENT_BYTES");
        let raw = Rlp::new(bytes);
        let version: u8 = raw.val_at(0)?;
        let (marker_index, primary_index) = match (version, raw.item_count()?) {
            (1, 8) => (4, 7),
            (2 | 3, 6) => (3, 5),
            _ => anyhow::bail!("CERTIFIED_INTENT_VERSION"),
        };
        let prior_raw: Vec<u8> = raw.val_at(2)?;
        let p = decode_concrete_state_provenance(&prior_raw)?;
        let marker: Vec<u8> = raw.val_at(marker_index)?;
        let m = decode_concrete_execution_marker(&marker)?;
        let provenance: Vec<u8> = raw.val_at(marker_index + 1)?;
        let next = decode_concrete_state_provenance(&provenance)?;
        ensure!(
            p.committed_state.root != [0; 32]
                && next.committed_state.root != [0; 32]
                && next.projection_hash != [0; 32],
            "CERTIFIED_INTENT_PROVENANCE"
        );
        let legacy_catalogs = if version == 1 {
            let prior_catalog: Vec<u8> = raw.val_at(3)?;
            let catalog: Vec<u8> = raw.val_at(6)?;
            let old_slots = decode_concrete_storage_catalog(&prior_catalog)?;
            let new_slots = decode_concrete_storage_catalog(&catalog)?;
            ensure!(
                p.catalog_hash == concrete_state_bytes_digest(&prior_catalog)
                    && next.catalog_hash == concrete_state_bytes_digest(&catalog)
                    && old_slots.iter().all(|s| new_slots.binary_search(s).is_ok()),
                "CERTIFIED_INTENT_CATALOG"
            );
            Some((prior_catalog, catalog))
        } else {
            None
        };
        ensure!(
            m.identity == p.identity
                && next.identity == p.identity
                && p.generation.checked_add(1) == Some(m.generation)
                && next.generation == m.generation
                && p.committed_state == m.prior_state
                && p.committed_state.period.checked_add(1) == Some(m.period)
                && next.committed_state.period == m.period
                && next.plan_hash == m.plan_hash
                && next.transactions_hash == m.transactions_hash
                && next.rewards_hash == m.rewards_hash,
            "CERTIFIED_INTENT_LINEAGE"
        );
        let binding = raw.val_at(1)?;
        let intent = Self {
            binding: if version == 3 {
                CertifiedPublicationBinding::LogicalEffects(binding)
            } else {
                CertifiedPublicationBinding::TrieRoots(binding)
            },
            prior: p,
            marker,
            provenance,
            legacy_catalogs,
            primary: CertifiedPrimaryPlan::decode(&raw.val_at::<Vec<u8>>(primary_index)?)?,
        };
        ensure!(intent.encode() == bytes, "CERTIFIED_INTENT_NONCANONICAL");
        Ok(intent)
    }
}

mod concrete;
mod signals;
pub use concrete::PreparedCertifiedState;
pub use signals::PublicationSignals;

#[cfg(test)]
mod tests;
