//! Stores canonical payloads and counts for pending and recently finalized transactions.

use super::*;
use std::sync::Arc;

/// One lookup result in request order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionManagerSidecarLookup {
    /// Original caller-provided request position.
    pub input_index: u64,
    /// Canonical transaction hash used as the sidecar key.
    pub hash: H256,
    /// True when `trx_rlp` was found in Rust-owned sidecar state.
    pub found: bool,
    /// Sidecar source: 0 missing, 1 non-finalized, 2 recently-finalized.
    pub source: u8,
    /// Canonical transaction RLP payload, when found.
    pub trx_rlp: Vec<u8>,
}

/// Recovery insertion entry consumed by the Rust-owned TransactionManager sidecar.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionManagerSidecarRecoveryEntry {
    /// Canonical transaction hash used as the sidecar key.
    pub hash: H256,
    /// True when recovery source marked this entry stale/finalized.
    pub finalized: bool,
    /// Canonical transaction RLP payload.
    pub trx_rlp: Vec<u8>,
}

/// Retains pending and recently finalized payloads and the transaction
/// count from storage. Recovery skips pending rows with finalized locations.
#[derive(Clone, Debug, Default)]
pub struct TransactionManagerSidecar {
    transaction_count: u64,
    // Prepared publications clone the maps before committing. Only immutable
    // payloads are shared with the current transaction service.
    non_finalized: HashMap<H256, Arc<[u8]>>,
    recently_finalized: HashMap<H256, Arc<[u8]>>,
    recently_finalized_periods: BTreeMap<u64, Vec<H256>>,
    gas_estimation_cache: TransactionGasEstimationCache,
}

impl TransactionManagerSidecarLookup {
    /// Missing sidecar lookup source.
    pub const SOURCE_MISSING: u8 = 0;
    /// Non-finalized sidecar lookup source.
    pub const SOURCE_NON_FINALIZED: u8 = 1;
    /// Recently-finalized sidecar lookup source.
    pub const SOURCE_RECENTLY_FINALIZED: u8 = 2;
}

impl TransactionManagerSidecar {
    /// Creates a TransactionManager live sidecar seeded with the persisted transaction count.
    pub fn new(initial_transaction_count: u64) -> Self {
        Self::new_with_gas_estimation_cache(initial_transaction_count, 0, 1)
    }

    /// Creates a TransactionManager sidecar with a configured gas-estimation cache.
    pub fn new_with_gas_estimation_cache(
        initial_transaction_count: u64,
        gas_estimation_cache_size: usize,
        gas_estimation_cache_delete_step: usize,
    ) -> Self {
        Self {
            transaction_count: initial_transaction_count,
            gas_estimation_cache: TransactionGasEstimationCache::new(
                gas_estimation_cache_size,
                gas_estimation_cache_delete_step,
            ),
            ..Self::default()
        }
    }

    /// Returns the transaction count, including transactions outside the cache.
    pub fn transaction_count(&self) -> u64 {
        self.transaction_count
    }

    /// Looks up an estimate for the same hash and proposal period.
    pub fn gas_estimation_cache_get(
        &self,
        hash: H256,
        proposal_period: u64,
    ) -> Result<Option<TransactionGasEstimationCacheEntry>> {
        self.gas_estimation_cache
            .get(TransactionGasEstimationCacheKey {
                hash,
                proposal_period,
            })
    }

    /// Stores the estimate under the transaction hash and proposal period.
    pub fn gas_estimation_cache_insert(
        &mut self,
        hash: H256,
        proposal_period: u64,
        gas_used: u64,
        result_rlp: Vec<u8>,
    ) -> Result<bool> {
        self.gas_estimation_cache.insert(
            TransactionGasEstimationCacheKey {
                hash,
                proposal_period,
            },
            gas_used,
            result_rlp,
        )
    }

    /// Returns the number of retained gas-estimation cache entries.
    pub fn gas_estimation_cache_len(&self) -> usize {
        self.gas_estimation_cache.len()
    }

    /// Update the count after the storage commit succeeds.
    pub fn set_transaction_count(&mut self, transaction_count: u64) {
        self.transaction_count = transaction_count;
    }

    /// Checks whether admission should treat this transaction as known.
    ///
    /// The queue still owns wall-clock known-cache expiry and supplies `queue_known`;
    /// Rust folds that fact together with manager sidecar membership so DAG/recently
    /// finalized payloads participate in one deterministic admission decision.
    pub fn is_transaction_known(&self, fact: TransactionManagerKnownFact) -> Result<bool> {
        ensure!(
            !fact.hash.is_zero(),
            "known transaction hash cannot be zero"
        );
        Ok(fact.queue_known
            || self.contains_non_finalized(fact.hash)
            || self.contains_recently_finalized(fact.hash))
    }

    /// Inserts or updates one non-finalized transaction payload in canonical form.
    pub fn insert_non_finalized(&mut self, hash: H256, trx_rlp: Vec<u8>) -> Result<()> {
        self.insert_non_finalized_bytes(hash, &trx_rlp)
    }

    pub(crate) fn insert_non_finalized_bytes(&mut self, hash: H256, trx_rlp: &[u8]) -> Result<()> {
        ensure!(!hash.is_zero(), "sidecar non-finalized hash cannot be zero");
        self.recently_finalized.remove(&hash);
        self.non_finalized.insert(hash, trx_rlp.into());
        Ok(())
    }

    /// Inserts or updates one recently-finalized transaction payload in canonical form.
    pub fn insert_recently_finalized(
        &mut self,
        period: u64,
        hash: H256,
        trx_rlp: Vec<u8>,
    ) -> Result<bool> {
        self.insert_recently_finalized_bytes(period, hash, &trx_rlp)
    }

    pub(crate) fn insert_recently_finalized_bytes(
        &mut self,
        period: u64,
        hash: H256,
        trx_rlp: &[u8],
    ) -> Result<bool> {
        ensure!(
            !hash.is_zero(),
            "sidecar recently-finalized hash cannot be zero"
        );
        let previous = self.non_finalized.remove(&hash);
        let removed = previous.is_some();
        let payload = previous
            .filter(|bytes| bytes.as_ref() == trx_rlp)
            .unwrap_or_else(|| Arc::from(trx_rlp));
        self.retain_finalized(period, hash, payload);
        Ok(removed)
    }

    fn retain_finalized(&mut self, period: u64, hash: H256, trx_rlp: Arc<[u8]>) {
        self.recently_finalized.insert(hash, trx_rlp);
        self.recently_finalized_periods
            .entry(period)
            .or_default()
            .push(hash);
    }

    /// Removes one non-finalized sidecar payload.
    pub fn remove_non_finalized(&mut self, hash: H256) -> bool {
        self.non_finalized.remove(&hash).is_some()
    }

    /// True when the hash exists in Rust-owned non-finalized sidecar state.
    pub fn contains_non_finalized(&self, hash: H256) -> bool {
        self.non_finalized.contains_key(&hash)
    }

    /// True when the hash exists in Rust-owned recently-finalized sidecar state.
    pub fn contains_recently_finalized(&self, hash: H256) -> bool {
        self.recently_finalized.contains_key(&hash)
    }

    /// Returns the number of Rust-owned non-finalized transaction sidecars.
    pub fn non_finalized_size(&self) -> usize {
        self.non_finalized.len()
    }

    /// Returns payloads for ordered hash requests, preserving input order.
    pub fn lookup_payloads_ordered(
        &self,
        requests: Vec<(u64, H256)>,
    ) -> Result<Vec<TransactionManagerSidecarLookup>> {
        let mut out = Vec::with_capacity(requests.len());
        for (input_index, hash) in requests {
            ensure!(!hash.is_zero(), "sidecar lookup hash cannot be zero");
            let (source, payload) = if let Some(payload) = self.non_finalized.get(&hash) {
                (
                    TransactionManagerSidecarLookup::SOURCE_NON_FINALIZED,
                    Some(payload),
                )
            } else if let Some(payload) = self.recently_finalized.get(&hash) {
                (
                    TransactionManagerSidecarLookup::SOURCE_RECENTLY_FINALIZED,
                    Some(payload),
                )
            } else {
                (TransactionManagerSidecarLookup::SOURCE_MISSING, None)
            };
            out.push(TransactionManagerSidecarLookup {
                input_index,
                hash,
                found: payload.is_some(),
                source,
                trx_rlp: payload.map(|bytes| bytes.to_vec()).unwrap_or_default(),
            });
        }
        Ok(out)
    }

    /// Moves finalized hashes from non-finalized to recently-finalized sidecar state.
    pub fn apply_finalized_transition(&mut self, period: u64, hashes: Vec<H256>) -> Result<()> {
        for hash in hashes {
            ensure!(
                !hash.is_zero(),
                "sidecar finalized transition hash cannot be zero"
            );
            if let Some(trx_rlp) = self.non_finalized.remove(&hash) {
                self.retain_finalized(period, hash, trx_rlp);
            }
        }
        Ok(())
    }

    /// Evicts recently-finalized payloads from one stale period.
    ///
    /// Returns the number of payloads removed from the recently-finalized hash map.
    pub fn evict_recently_finalized_stale_period(&mut self, stale_period: u64) -> usize {
        self.recently_finalized_periods
            .remove(&stale_period)
            .map(|hashes| {
                hashes
                    .into_iter()
                    .filter(|hash| self.recently_finalized.remove(hash).is_some())
                    .count()
            })
            .unwrap_or_default()
    }

    /// Inserts recovery payloads into non-finalized sidecar state.
    ///
    /// Entries marked finalized are skipped to avoid restoring stale payloads.
    /// Returns the number of inserted non-finalized payloads.
    pub fn insert_recovery_entries(
        &mut self,
        entries: Vec<TransactionManagerSidecarRecoveryEntry>,
    ) -> Result<usize> {
        let mut inserted = 0usize;
        for entry in entries {
            ensure!(
                !entry.hash.is_zero(),
                "sidecar recovery hash cannot be zero"
            );
            if entry.finalized {
                self.non_finalized.remove(&entry.hash);
                continue;
            }
            self.recently_finalized.remove(&entry.hash);
            self.non_finalized.insert(entry.hash, entry.trx_rlp.into());
            inserted += 1;
        }
        Ok(inserted)
    }
}
