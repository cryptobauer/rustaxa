//! Stores validated vote hashes and restores bounded FIFO checkpoint deltas.

use ethereum_types::H256;
use std::collections::{HashSet, VecDeque};

/// Fixed-capacity replay cache for PBFT vote validation.
///
/// The cache mirrors the legacy insertion/eviction shape: inserting an
/// existing hash is idempotent, new hashes are appended to FIFO expiration
/// order, and crossing `max_size` removes `delete_step` oldest hashes. It owns
/// only vote hashes; callers remain responsible for deciding when validation
/// has progressed far enough to insert.
#[derive(Debug, Clone)]
pub struct PbftVoteReplayCache {
    max_size: usize,
    delete_step: usize,
    hashes: HashSet<H256>,
    expiration: VecDeque<H256>,
}

/// Bounded replay-cache delta captured before one possible hash insertion.
///
/// The checkpoint stores only the incoming hash and any FIFO entry that the
/// insertion can evict. It never clones the full replay set or expiration
/// queue and can restore their exact pre-insertion membership and order.
#[derive(Debug, Clone, Eq, PartialEq)]
pub(crate) struct PbftVoteReplayCheckpoint {
    vote_hash: H256,
    was_present: bool,
    evicted: Option<H256>,
}

impl PbftVoteReplayCache {
    /// Creates an empty replay cache with legacy-compatible capacity controls.
    ///
    /// `delete_step` values of zero are normalized to one so eviction always
    /// makes progress if a caller provides a malformed configuration.
    #[must_use]
    pub fn new(max_size: usize, delete_step: usize) -> Self {
        Self {
            max_size,
            delete_step: delete_step.max(1),
            hashes: HashSet::new(),
            expiration: VecDeque::new(),
        }
    }

    /// Returns whether `vote_hash` is already present in replay protection.
    #[must_use]
    pub fn contains(&self, vote_hash: H256) -> bool {
        self.hashes.contains(&vote_hash)
    }

    /// Inserts `vote_hash` and returns whether it was newly inserted.
    ///
    /// Edge behavior:
    /// - Duplicate inserts return false and do not refresh expiration order.
    /// - If `max_size` is zero, the inserted hash is immediately evicted.
    pub fn insert(&mut self, vote_hash: H256) -> bool {
        if !self.hashes.insert(vote_hash) {
            return false;
        }

        self.expiration.push_back(vote_hash);
        if self.hashes.len() > self.max_size {
            for _ in 0..self.delete_step {
                let Some(expired) = self.expiration.pop_front() else {
                    break;
                };
                self.hashes.remove(&expired);
                if self.hashes.len() <= self.max_size {
                    break;
                }
            }
        }
        true
    }

    /// Captures the bounded FIFO delta for a subsequent insertion of `vote_hash`.
    pub(crate) fn checkpoint_insert(&self, vote_hash: H256) -> PbftVoteReplayCheckpoint {
        let was_present = self.hashes.contains(&vote_hash);
        let evicted = if !was_present && self.hashes.len().saturating_add(1) > self.max_size {
            self.expiration.front().copied()
        } else {
            None
        };
        PbftVoteReplayCheckpoint {
            vote_hash,
            was_present,
            evicted,
        }
    }

    /// Restores the exact replay membership and FIFO order captured by a checkpoint.
    pub(crate) fn restore_insert(&mut self, checkpoint: PbftVoteReplayCheckpoint) {
        if checkpoint.was_present {
            return;
        }
        self.hashes.remove(&checkpoint.vote_hash);
        if self.expiration.back() == Some(&checkpoint.vote_hash) {
            self.expiration.pop_back();
        }
        if let Some(hash) = checkpoint.evicted {
            self.hashes.insert(hash);
            self.expiration.push_front(hash);
        }
    }

    /// Returns the number of hashes currently retained.
    #[must_use]
    pub fn len(&self) -> usize {
        self.hashes.len()
    }

    /// Returns true when no hashes are currently retained.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hashes.is_empty()
    }
}

#[cfg(test)]
mod tests;
