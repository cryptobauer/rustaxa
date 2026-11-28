//! Exact logical primary writes for one certified, paired publication.
use super::*;
use crate::{
    CertifiedConcreteCommit, ConcreteLifecycleObservation, ConcreteStateLifecycle,
    PreparedConcreteTransition,
};
use crate::{Column, StorageWriteBatch, StoredFinalizedRewardVoteCursor};
use anyhow::{Result, ensure};
use rlp::{Rlp, RlpStream};
use rocksdb::WriteBatchIteratorCf;
use rustaxa_types::FinalChainBlockNumber;
use rustaxa_types::codec::rlp::concrete_lifecycle::{
    concrete_storage_slot_catalog_hash, decode_concrete_execution_marker,
    decode_concrete_state_provenance, decode_concrete_storage_catalog,
    encode_concrete_execution_marker, encode_concrete_state_provenance,
    encode_concrete_storage_catalog,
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

struct Collect {
    names: HashMap<u32, Column>,
    rows: BTreeMap<(String, Vec<u8>), (Column, Option<Vec<u8>>)>,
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
            let column = Column::all()
                .iter()
                .copied()
                .find(|c| c.name() == name)
                .ok_or_else(|| anyhow::anyhow!("CERTIFIED_PRIMARY_COLUMN"))?;
            let key: Vec<u8> = raw.val_at(1)?;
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
        for column in Column::all() {
            let mut probe = self.create_write_batch();
            self.batch_put_raw(&mut probe, *column, b"", b"")?;
            let mut id = Id(None);
            probe.iterate_cf(&mut id);
            ensure!(
                collector
                    .names
                    .insert(
                        id.0.ok_or_else(|| anyhow::anyhow!("CERTIFIED_PRIMARY_CF_ID"))?,
                        *column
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
        let mut encoded_bound = 16_usize;
        let mut rows = Vec::new();
        for ((name, key), (column, next)) in collector.rows {
            let prior = crate::db::DbReader::get(self, column, &key)?;
            encoded_bound = encoded_bound
                .checked_add(
                    128 + name.len()
                        + key.len()
                        + prior.as_ref().map_or(0, |p| p.as_ref().len())
                        + next.as_ref().map_or(0, Vec::len),
                )
                .ok_or_else(|| anyhow::anyhow!("CERTIFIED_PRIMARY_SIZE_OVERFLOW"))?;
            ensure!(
                encoded_bound <= MAX_BYTES,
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
        let actual = plan.rows.iter().filter(|row| {
            matches!(
                row.column,
                Column::ExtraRewardVotes | Column::FinalizedRewardVoteCursor
            ) || (row.column == Column::LatestRoundTwoTPlusOneVotes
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

/// Durable work written only after the application checks the full transition.
/// This record is not independent certificate or execution authority.
pub struct CertifiedPublicationIntent {
    binding: Vec<u8>,
    prior: ConcreteLifecycleObservation,
    marker: Vec<u8>,
    provenance: Vec<u8>,
    catalog: Vec<u8>,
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
        &self.binding
    }
    pub fn prior(&self) -> &ConcreteLifecycleObservation {
        &self.prior
    }
    pub fn plan_hash(&self) -> Result<[u8; 32]> {
        Ok(decode_concrete_execution_marker(&self.marker)?.plan_hash)
    }
    pub fn next_identity(&self) -> Result<ConcreteStateIdentity> {
        let p = decode_concrete_state_provenance(&self.provenance)?;
        Ok(ConcreteStateIdentity {
            period: FinalChainBlockNumber::new(p.committed_state.period),
            state_root: p.committed_state.root,
        })
    }
    pub fn encode(&self) -> Vec<u8> {
        let mut out = RlpStream::new_list(8);
        out.append(&1_u8)
            .append(&self.binding)
            .append(&self.prior.provenance_rlp)
            .append(&self.prior.catalog_rlp)
            .append(&self.marker)
            .append(&self.provenance)
            .append(&self.catalog)
            .append(&self.primary.encode());
        out.out().to_vec()
    }
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_BYTES, "CERTIFIED_INTENT_BYTES");
        let raw = Rlp::new(bytes);
        ensure!(
            raw.is_list() && raw.item_count()? == 8 && raw.val_at::<u8>(0)? == 1,
            "CERTIFIED_INTENT_VERSION"
        );
        let prior_raw: Vec<u8> = raw.val_at(2)?;
        let prior_catalog: Vec<u8> = raw.val_at(3)?;
        let p = decode_concrete_state_provenance(&prior_raw)?;
        let marker: Vec<u8> = raw.val_at(4)?;
        let m = decode_concrete_execution_marker(&marker)?;
        let provenance: Vec<u8> = raw.val_at(5)?;
        let next = decode_concrete_state_provenance(&provenance)?;
        let catalog: Vec<u8> = raw.val_at(6)?;
        let old_slots = decode_concrete_storage_catalog(&prior_catalog)?;
        let new_slots = decode_concrete_storage_catalog(&catalog)?;
        ensure!(
            encode_concrete_state_provenance(&p) == prior_raw
                && encode_concrete_execution_marker(&m) == marker
                && encode_concrete_state_provenance(&next) == provenance
                && p.catalog_hash == concrete_storage_slot_catalog_hash(old_slots.iter().copied())
                && next.catalog_hash
                    == concrete_storage_slot_catalog_hash(new_slots.iter().copied())
                && p.committed_state.root != [0; 32]
                && next.committed_state.root != [0; 32]
                && next.projection_hash != [0; 32],
            "CERTIFIED_INTENT_PROVENANCE"
        );
        ensure!(
            encode_concrete_storage_catalog(old_slots.iter().copied()) == prior_catalog
                && encode_concrete_storage_catalog(new_slots.iter().copied()) == catalog
                && old_slots.iter().all(|s| new_slots.binary_search(s).is_ok()),
            "CERTIFIED_INTENT_CATALOG"
        );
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
        let intent = Self {
            binding: raw.val_at(1)?,
            prior: ConcreteLifecycleObservation {
                identity: p.identity,
                committed: ConcreteStateIdentity {
                    period: FinalChainBlockNumber::new(p.committed_state.period),
                    state_root: p.committed_state.root,
                },
                generation: p.generation,
                provenance_rlp: prior_raw,
                catalog_rlp: prior_catalog,
                pending_marker_rlp: Vec::new(),
            },
            marker,
            provenance,
            catalog,
            primary: CertifiedPrimaryPlan::decode(&raw.val_at::<Vec<u8>>(7)?)?,
        };
        ensure!(intent.encode() == bytes, "CERTIFIED_INTENT_NONCANONICAL");
        Ok(intent)
    }
}

mod concrete;
pub use concrete::PreparedCertifiedState;

#[cfg(test)]
mod tests;
