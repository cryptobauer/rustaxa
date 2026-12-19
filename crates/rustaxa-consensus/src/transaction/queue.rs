//! Stores validated transaction bytes and maintains sender and nonce indexes
//! for proposal ordering. The known hash cache can outlive a queue entry.

use anyhow::{Result, ensure};
use ethereum_types::{H160, H256, U256};
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

mod gossip;
pub use gossip::PeerKnowledge;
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
    /// True when the requested count covers all proposable entries.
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
/// Remove proposable transactions below the supplied account nonce.
/// A missing account leaves that sender's transactions unchanged.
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
    signed_decode: bool,
}

/// FIFO transaction-known cache used by the Rust-backed queue admission path.
/// Local FIFO cache. Repeated inserts preserve the original eviction order.
/// Overflow removes the oldest `delete_step` hashes.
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
    known_transactions: Arc<KnownTransactionCache>,
    gossip_progress: [gossip::GossipProgress; 2],
    last_gossip_sender: [Option<H160>; 2],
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
    // Only the owner that inserted a freshly decoded signed envelope can
    // establish this property. Public queue entries can contain arbitrary facts.
    pub(super) fn mark_signed_decode(&mut self, hash: H256) {
        if let Some(slot) = self.entries.get_mut(&hash) {
            slot.signed_decode = true;
        }
    }

    pub(crate) fn signed_proposal_facts(&self, hash: H256, bytes: &[u8]) -> Option<(U256, H160)> {
        let slot = self.entries.get(&hash)?;
        (slot.proposable && slot.signed_decode && slot.entry.rlp == bytes)
            .then_some((slot.entry.nonce, slot.entry.sender))
    }

    /// Creates an empty transaction queue with the same derived limits as the legacy C++ queue.
    pub fn new(max_size: u64) -> Self {
        Self {
            entries: HashMap::new(),
            known_transactions: Arc::new(KnownTransactionCache::new(
                max_size.saturating_mul(2),
                max_size / 5,
            )),
            gossip_progress: Default::default(),
            last_gossip_sender: [None; 2],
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
        (self.entries.len() - self.non_proposable_transactions.len()) as u64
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
        if let Some(known) = Arc::get_mut(&mut self.known_transactions) {
            return known.insert(hash);
        }
        if self.known_transactions.contains(hash) {
            return false;
        }
        Arc::make_mut(&mut self.known_transactions).insert(hash)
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
        if let Some(known) = Arc::get_mut(&mut self.known_transactions) {
            known.erase(hash);
        } else if self.known_transactions.contains(hash) {
            Arc::make_mut(&mut self.known_transactions).erase(hash);
        }
    }

    /// Returns canonical transaction bytes and metadata for a queued hash.
    pub fn transaction(&self, hash: H256) -> Option<TransactionQueueEntry> {
        self.entries.get(&hash).map(|stored| stored.entry.clone())
    }

    /// Returns true when non-proposer transactions reached their configured limit.
    pub fn non_proposable_transactions_over_the_limit(&self) -> bool {
        self.non_proposable_transactions.len() as u64 >= self.max_non_proposable_size
    }
}
