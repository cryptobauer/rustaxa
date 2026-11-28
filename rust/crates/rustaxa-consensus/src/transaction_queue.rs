//! Deterministic transaction-pool metadata for Rust-backed transaction queue shims.
//!
//! The queue stores transaction metadata and canonical transaction bytes needed for consensus-facing pool decisions.
//! C++ supplies validated RLP at insertion time and materializes `Transaction` objects on demand for legacy API callers.
//! C++ still owns signature/state validation, event dispatch, and final object materialization. Rust owns deterministic
//! insertion, same-sender nonce replacement, priority ordering, non-proposable expiry planning, queued payload retention,
//! known-cache expiration, overflow/drop observation, purge planning, gas-price threshold accounting, and the
//! production bridge routes that source FinalChain account facts for purge.

use anyhow::{Result, ensure};
use ethereum_types::{H160, H256, U256};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

mod mutation;
mod ordering;
#[cfg(test)]
mod tests;

/// Metadata for a transaction known to the Rust queue.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransactionQueueEntry {
    /// Canonical transaction hash.
    pub hash: H256,
    /// Transaction sender.
    pub sender: H160,
    /// Transaction nonce.
    pub nonce: U256,
    /// Transaction gas price.
    pub gas_price: U256,
    /// Transaction gas limit.
    pub gas: u64,
    /// Raw transaction data size in bytes.
    pub data_size: u64,
    /// Canonical transaction RLP bytes retained while the transaction is queued.
    pub rlp: Vec<u8>,
    /// Final-chain block number observed when the transaction became non-proposable.
    pub last_block_number: u64,
}

/// Insert status mirroring C++ `TransactionStatus`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TransactionQueueInsertStatus {
    #[default]
    Inserted,
    InsertedNonProposable,
    Known,
    Overflow,
}

/// Result of inserting a transaction into [`TransactionQueue`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TransactionQueueInsertOutcome {
    /// Insert status.
    pub status: TransactionQueueInsertStatus,
    /// Hash accepted by Rust, when an entry was accepted.
    pub inserted_hash: Option<H256>,
    /// Hashes that stayed known but moved from proposer ordering to non-proposer state.
    pub demoted_hashes: Vec<H256>,
    /// Hashes dropped entirely because proposer overflow eviction ran.
    pub overflow_removed_hashes: Vec<H256>,
}

/// Result of erasing one hash from Rust queue metadata.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TransactionQueueEraseOutcome {
    /// Whether the hash was removed.
    pub removed: bool,
    /// Whether the removed entry was proposable.
    pub removed_proposable: bool,
    /// Removed live metadata, when the hash existed.
    pub removed_entry: Option<TransactionQueueEntry>,
}

/// Result of explicit proposer -> non-proposer demotion for one known transaction.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TransactionQueueDemoteStatus {
    #[default]
    NotFound,
    AlreadyNonProposable,
    Demoted,
}

/// Result of an explicit demotion attempt.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TransactionQueueDemoteOutcome {
    /// Outcome status for the requested hash.
    pub status: TransactionQueueDemoteStatus,
    /// Final entry metadata after demotion (when known).
    pub entry: Option<TransactionQueueEntry>,
}

/// Deterministic result for ordered-read operations.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TransactionQueueOrderedHashesPlan {
    /// Ordered hashes that match the request.
    pub hashes: Vec<H256>,
    /// Caller requested cardinality.
    pub requested_count: u64,
    /// True when all proposer entries were returned.
    pub complete: bool,
}

/// Result of purge-like operations.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TransactionQueuePurgeOutcome {
    /// Hashes removed from Rust queue metadata.
    pub removed_hashes: Vec<H256>,
}

/// FinalChain account nonce fact consumed by queue purge planning.
///
/// The pure queue planner intentionally accepts explicit account facts so tests and higher-level bridges can validate
/// deterministic behavior without coupling this domain type to a FinalChain runtime. Production Rust bridges source one
/// fact for every proposable account from Rust FinalChain before calling the planner. Rust removes proposer transactions
/// whose nonce is below the supplied finalized account nonce. Missing accounts are explicit no-ops. Inputs are account
/// addresses and finalized account nonces; output is the deterministic removed-hash list in fact order, preserving
/// per-account nonce order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionQueueAccountNonceFact {
    /// Account owning proposer transactions.
    pub sender: H160,
    /// True when FinalChain account state exists for `sender`.
    pub account_found: bool,
    /// Finalized account nonce read from FinalChain.
    pub account_nonce: U256,
}

#[derive(Clone, Debug)]
struct StoredTransaction {
    entry: TransactionQueueEntry,
    proposable: bool,
}

/// FIFO transaction-known cache used by the Rust-backed queue admission path.
///
/// The cache mirrors legacy `ExpirationCache` behavior for transaction hashes: insertions are idempotent, insertion
/// order drives eviction, and once the configured maximum size is exceeded the oldest `delete_step` hashes are removed.
/// The cache is local node bookkeeping rather than consensus state. Inputs and outputs are transaction hashes only;
/// zero hashes are not special-cased so callers can preserve legacy cache semantics at the C++ API boundary.
#[derive(Clone, Debug)]
struct KnownTransactionCache {
    cache: HashSet<H256>,
    expiration: VecDeque<H256>,
    max_size: u64,
    delete_step: u64,
}

impl KnownTransactionCache {
    fn new(max_size: u64, delete_step: u64) -> Self {
        Self {
            cache: HashSet::new(),
            expiration: VecDeque::new(),
            max_size,
            delete_step,
        }
    }

    fn insert(&mut self, hash: H256) -> bool {
        if !self.cache.insert(hash) {
            return false;
        }

        self.expiration.push_back(hash);
        if self.cache.len() as u64 > self.max_size {
            for _ in 0..self.delete_step {
                if let Some(expired) = self.expiration.pop_front() {
                    self.cache.remove(&expired);
                } else {
                    break;
                }
            }
        }
        true
    }

    fn contains(&self, hash: H256) -> bool {
        self.cache.contains(&hash)
    }

    fn erase(&mut self, hash: H256) {
        self.cache.remove(&hash);
    }
}

/// Rust-owned transaction queue metadata and deterministic ordering state.
///
/// Invariants:
/// - a hash appears at most once across proposer and non-proposer indexes
/// - each `(sender, nonce)` proposer slot points to the highest-gas-price proposable transaction for that slot
/// - gas-price totals include only proposer transactions
/// - `data_size` includes proposer and non-proposer payload sizes
#[derive(Clone)]
pub struct TransactionQueue {
    entries: HashMap<H256, StoredTransaction>,
    known_transactions: KnownTransactionCache,
    account_nonce_transactions: BTreeMap<H160, BTreeMap<U256, H256>>,
    queue_transactions_gas_prices: BTreeMap<Reverse<U256>, u64>,
    non_proposable_transactions: BTreeMap<H256, u64>,
    data_size: u64,
    max_size: u64,
    max_data_size: u64,
    max_non_proposable_size: u64,
    max_single_account_transactions_size: u64,
    non_proposable_expiry_limit: u64,
}

impl TransactionQueue {
    /// Creates an empty transaction queue with the same derived limits as the legacy C++ queue.
    pub fn new(max_size: u64) -> Self {
        Self {
            entries: HashMap::new(),
            known_transactions: KnownTransactionCache::new(
                max_size.saturating_mul(2),
                max_size / 5,
            ),
            account_nonce_transactions: BTreeMap::new(),
            queue_transactions_gas_prices: BTreeMap::new(),
            non_proposable_transactions: BTreeMap::new(),
            data_size: 0,
            max_size,
            max_data_size: max_size.saturating_mul(1024),
            max_non_proposable_size: max_size * 20 / 100,
            max_single_account_transactions_size: max_size * 5 / 100,
            non_proposable_expiry_limit: 10,
        }
    }

    /// Returns the number of proposable transactions.
    pub fn size(&self) -> u64 {
        self.entries
            .values()
            .filter(|entry| entry.proposable)
            .count() as u64
    }

    /// Returns true when either proposer or non-proposer indexes contain `hash`.
    pub fn contains(&self, hash: H256) -> bool {
        self.entries.contains_key(&hash)
    }

    pub(crate) fn is_proposable(&self, hash: H256) -> bool {
        self.entries
            .get(&hash)
            .is_some_and(|entry| entry.proposable)
    }

    /// Marks `hash` as recently known to the local transaction admission cache.
    ///
    /// The cache is independent from live proposer/non-proposer queue membership and is used to suppress duplicate
    /// re-admission attempts after transactions leave live queue state. It evicts older hashes with the same FIFO
    /// capacity and delete-step policy as the legacy C++ `ExpirationCache`.
    pub fn mark_transaction_known(&mut self, hash: H256) -> bool {
        self.known_transactions.insert(hash)
    }

    /// Returns true when `hash` is present in the local transaction-known cache.
    pub fn is_transaction_known(&self, hash: H256) -> bool {
        self.known_transactions.contains(hash)
    }

    /// Removes `hash` from the local transaction-known cache.
    ///
    /// This is used for queue-owned expiry and overflow plans where legacy behavior allowed the same hash to be
    /// admitted again after the queue dropped it from both live state and the known cache.
    pub fn forget_transaction_known(&mut self, hash: H256) {
        self.known_transactions.erase(hash);
    }

    /// Returns canonical transaction bytes and metadata for a queued hash.
    ///
    /// The returned entry is cloned because the CXX bridge transfers owned bytes
    /// to C++ for legacy `Transaction` materialization. Missing hashes return `None`.
    pub fn transaction(&self, hash: H256) -> Option<TransactionQueueEntry> {
        self.entries.get(&hash).map(|stored| stored.entry.clone())
    }

    /// Returns true when non-proposer transactions reached their configured limit.
    pub fn non_proposable_transactions_over_the_limit(&self) -> bool {
        self.non_proposable_transactions.len() as u64 >= self.max_non_proposable_size
    }
}
