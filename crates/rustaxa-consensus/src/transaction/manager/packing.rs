//! Plans proposer candidates and caches gas estimates by transaction and period.

use super::*;

/// Candidate identity and declared gas before estimation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionPackCandidate {
    /// Canonical transaction hash.
    pub hash: H256,
    /// Gas limit declared in the signed transaction.
    pub declared_gas: u64,
}

/// Decision before an expensive gas estimate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionPackCandidateDecision {
    /// Whether to request an estimate for this candidate.
    pub should_estimate: bool,
}

/// Gas estimate for one candidate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionPackEstimate {
    /// Canonical transaction hash corresponding to the estimated candidate.
    pub hash: H256,
    /// Gas charged to the proposal if selected.
    pub gas_used: u64,
}

/// Key for one TransactionManager gas-estimation cache entry.
///
/// The key preserves the legacy cache dimensions: a canonical transaction hash
/// plus the proposal period used for the FinalChain/EVM dry run.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TransactionGasEstimationCacheKey {
    /// Canonical transaction hash being estimated.
    pub hash: H256,
    /// Proposal period for the estimate.
    pub proposal_period: u64,
}

/// Retain gas used separately so packing can reuse the estimate without
/// decoding the execution result.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionGasEstimationCacheEntry {
    /// Gas used by the estimate.
    pub gas_used: u64,
    /// Opaque execution result.
    pub result_rlp: Vec<u8>,
}

/// Bounded FIFO cache keyed by transaction hash and proposal period.
#[derive(Clone, Debug)]
pub struct TransactionGasEstimationCache {
    max_size: usize,
    delete_step: usize,
    entries: HashMap<TransactionGasEstimationCacheKey, TransactionGasEstimationCacheEntry>,
    insertion_order: VecDeque<TransactionGasEstimationCacheKey>,
}

impl TransactionGasEstimationCache {
    /// Creates a bounded FIFO cache.
    ///
    /// A `max_size` of zero disables retention. `delete_step` is clamped to one
    /// when eviction is required so oversized caches always make progress.
    pub fn new(max_size: usize, delete_step: usize) -> Self {
        Self {
            max_size,
            delete_step: delete_step.max(1),
            entries: HashMap::new(),
            insertion_order: VecDeque::new(),
        }
    }

    /// Returns a cached result for `key`, when present.
    pub fn get(
        &self,
        key: TransactionGasEstimationCacheKey,
    ) -> Result<Option<TransactionGasEstimationCacheEntry>> {
        ensure!(
            !key.hash.is_zero(),
            "gas-estimation cache hash cannot be zero"
        );
        Ok(self.entries.get(&key).cloned())
    }

    /// Stores the gas estimate and a nonempty result payload for `key`.
    ///
    /// Existing keys keep their original FIFO position, matching the legacy
    /// cache insert behavior where duplicate inserts are ignored.
    pub fn insert(
        &mut self,
        key: TransactionGasEstimationCacheKey,
        gas_used: u64,
        result_rlp: Vec<u8>,
    ) -> Result<bool> {
        ensure!(
            !key.hash.is_zero(),
            "gas-estimation cache hash cannot be zero"
        );
        ensure!(
            !result_rlp.is_empty(),
            "gas-estimation cache result payload cannot be empty"
        );

        if self.max_size == 0 || self.entries.contains_key(&key) {
            return Ok(false);
        }

        self.entries.insert(
            key,
            TransactionGasEstimationCacheEntry {
                gas_used,
                result_rlp,
            },
        );
        self.insertion_order.push_back(key);
        if self.entries.len() > self.max_size {
            self.evict_oldest();
        }
        Ok(true)
    }

    /// Returns the number of retained cache entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns true when the cache has no retained entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn evict_oldest(&mut self) {
        for _ in 0..self.delete_step {
            let Some(key) = self.insertion_order.pop_front() else {
                break;
            };
            self.entries.remove(&key);
            if self.entries.len() <= self.max_size {
                break;
            }
        }
    }
}

impl Default for TransactionGasEstimationCache {
    fn default() -> Self {
        Self::new(0, 1)
    }
}

/// Selection and queue effects of an estimate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionPackEstimateOutcome {
    /// Hash of the estimated candidate.
    pub hash: H256,
    /// Whether to include this transaction in the proposal.
    pub selected: bool,
    /// Whether to demote this transaction in the queue.
    pub demote_to_non_proposable: bool,
    /// True when the legacy "remaining space cannot fit even the smallest transaction" rule stops the scan.
    pub stop: bool,
    /// Gas to record with the selected transaction.
    pub gas_used: u64,
}

/// Track the weight of one packing pass without changing the queue.
/// The minimum gas must be positive. Fit and stop checks use wrapping
/// arithmetic to preserve the protocol behavior.
#[derive(Clone, Debug)]
pub struct TransactionPackingPlanner {
    weight_limit: u64,
    min_transaction_gas: u64,
    total_weight: u64,
}

impl TransactionPackingPlanner {
    /// Creates a planner for one proposal-packing pass.
    pub fn new(weight_limit: u64, min_transaction_gas: u64) -> Result<Self> {
        ensure!(
            min_transaction_gas != 0,
            "minimum transaction gas must be non-zero"
        );
        Ok(Self {
            weight_limit,
            min_transaction_gas,
            total_weight: 0,
        })
    }

    /// Maximum number of ordered queue candidates to fetch for this pass.
    pub fn max_candidate_count(&self) -> u64 {
        self.weight_limit / self.min_transaction_gas
    }

    /// Decides whether a candidate can proceed to live gas estimation.
    pub fn consider_candidate(
        &self,
        candidate: TransactionPackCandidate,
    ) -> Result<TransactionPackCandidateDecision> {
        ensure!(
            !candidate.hash.is_zero(),
            "transaction candidate hash cannot be zero"
        );
        Ok(TransactionPackCandidateDecision {
            should_estimate: self.total_weight.wrapping_add(candidate.declared_gas)
                <= self.weight_limit,
        })
    }

    /// Applies an estimate and returns the selection and queue actions.
    pub fn record_estimate(
        &mut self,
        estimate: TransactionPackEstimate,
    ) -> Result<TransactionPackEstimateOutcome> {
        ensure!(
            !estimate.hash.is_zero(),
            "transaction estimate hash cannot be zero"
        );
        if estimate.gas_used < self.min_transaction_gas {
            return Ok(TransactionPackEstimateOutcome {
                hash: estimate.hash,
                selected: false,
                demote_to_non_proposable: true,
                stop: false,
                gas_used: estimate.gas_used,
            });
        }

        self.total_weight = self.total_weight.wrapping_add(estimate.gas_used);
        Ok(TransactionPackEstimateOutcome {
            hash: estimate.hash,
            selected: true,
            demote_to_non_proposable: false,
            stop: self.weight_limit.wrapping_sub(self.total_weight) <= self.min_transaction_gas,
            gas_used: estimate.gas_used,
        })
    }
}
