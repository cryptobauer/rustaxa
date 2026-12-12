//! Queues consecutive periods from peers. The next period supplies cert votes for its
//! predecessor. The last entry needs a separate certificate before it can be processed.

use anyhow::{Context, Result, anyhow, bail, ensure};
use ethereum_types::H256;
use rlp::{Rlp, RlpStream};
use rustaxa_types::codec::rlp::dag::{DagBlockRlp, FinalizedDagBlockBundleRlp};
use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;
use rustaxa_types::pbft::PbftBlockLink;
use rustaxa_types::{
    DagBlock, LegacyTransactionEnvelope, decode_optimized_pillar_votes_bundle_rlp,
};
use rustaxa_vdf::vdf_sortition::decode_vdf_sortition_payload;
use std::collections::{HashSet, VecDeque};

use crate::pbft_vote_validation::inspect_canonical_pbft_vote;

mod certificate;
mod period_payload;
mod sync_packet;
mod transaction_payload;

use crate::rlp_validation::{ensure_exact_list_items, ensure_single_rlp_value};
use certificate::{validate_cert_vote_rlps, validate_previous_cert_bundle};
pub use period_payload::EncodedPeriodDataQueuePushRequest;
use period_payload::decode_encoded_period_data_queue_push_with_vote_validation;
pub(crate) use period_payload::{
    DecodedPeriodDataQueuePush, decode_encoded_period_data_queue_push,
};
pub(crate) use sync_packet::{DecodedPbftSyncPacketPrecheck, decode_pbft_sync_packet_precheck};
use transaction_payload::{decode_dag_transaction_hashes, decode_period_transactions};

/// The entry keeps the original peer, period bytes and decoded identities together.
/// Generation zero means the caller does not track sync requests. The embedded cert votes
/// refer to the preceding PBFT block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeriodDataQueueEntryRef {
    pub period_data_rlp: Vec<u8>,
    pub source_peer_id: [u8; 64],
    pub sync_generation: u64,
    pub period: u64,
    pub block_hash: H256,
    pub prev_block_hash: H256,
    pub pivot_hash: H256,
    pub final_chain_hash: H256,
    pub reward_vote_hashes: Vec<H256>,
    pub pillar_vote_rlps: Vec<Vec<u8>>,
    pub transaction_rlps: Vec<Vec<u8>>,
    pub previous_cert_vote_rlps: Vec<Vec<u8>>,
    pub dag_transaction_hashes: Vec<H256>,
    pub period_data_transaction_hashes: Vec<H256>,
    pub period_data_transaction_identities: Vec<PeriodDataQueueTransactionIdentity>,
    pub previous_cert_votes_present: bool,
    pub previous_cert_first_vote_has_weight: bool,
    pub pillar_votes_present: bool,
    pub extra_data_present: bool,
    pub extra_data_pillar_block_hash_present: bool,
}

/// Retains the transaction's original list position, recovered sender and canonical hash.
/// The nonce is a 32-byte big-endian integer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeriodDataQueueTransactionIdentity {
    pub input_index: u64,
    pub hash: H256,
    pub transaction_nonce: [u8; 32],
    pub sender: [u8; 20],
}

/// Supply the current chain height for sequence checks. Any separate cert votes belong to
/// the new entry itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeriodDataQueuePushRequest {
    pub entry: PeriodDataQueueEntryRef,
    pub max_pbft_size: u64,
    pub current_block_cert_vote_rlps: Vec<Vec<u8>>,
}

/// The effective size can be zero while the queue still contains an entry that lacks cert
/// votes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeriodDataQueueSnapshot {
    pub period: u64,
    pub syncing_period: u64,
    pub last_block_hash_or_chain: H256,
    pub size: usize,
    pub empty: bool,
}

/// `clear_existing` indicates that chain progress displaced older entries. The effective
/// size counts processable entries after the push.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeriodDataQueuePushOutcome {
    pub accepted: bool,
    pub clear_existing: bool,
    pub expected_next_period: u64,
    pub actual_period: u64,
    pub current_period: u64,
    pub effective_size: usize,
}

/// The current certificate comes from the next entry or the separate last-block bundle. The
/// previous certificate belongs to the popped period data. A zero sync generation indicates
/// that the caller supplied no generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeriodDataQueuePopPlan {
    pub period_data_rlp: Vec<u8>,
    pub source_peer_id: [u8; 64],
    pub sync_generation: u64,
    pub entry_period: u64,
    pub block_hash: H256,
    pub prev_block_hash: H256,
    pub pivot_hash: H256,
    pub final_chain_hash: H256,
    pub reward_vote_hashes: Vec<H256>,
    pub pillar_vote_rlps: Vec<Vec<u8>>,
    pub transaction_rlps: Vec<Vec<u8>>,
    pub cert_vote_rlps: Vec<Vec<u8>>,
    pub previous_cert_vote_rlps: Vec<Vec<u8>>,
    pub dag_transaction_hashes: Vec<H256>,
    pub period_data_transaction_hashes: Vec<H256>,
    pub period_data_transaction_identities: Vec<PeriodDataQueueTransactionIdentity>,
    pub previous_cert_votes_present: bool,
    pub previous_cert_first_vote_has_weight: bool,
    pub pillar_votes_present: bool,
    pub extra_data_present: bool,
    pub extra_data_pillar_block_hash_present: bool,
    pub use_last_block_cert_votes: bool,
    pub current_period: u64,
    pub effective_size: usize,
}

/// Push accepts the period after the greater of the tracked period and chain height. An
/// empty queue also accepts the period two above the chain height. The effective size
/// excludes a last entry without cert votes.
#[derive(Debug, Default, Clone)]
pub struct PeriodDataQueue {
    entries: VecDeque<PeriodDataQueueEntryRef>,
    period: u64,
    last_block_cert_vote_rlps: Vec<Vec<u8>>,
}

impl PeriodDataQueue {
    /// Creates an empty period-data queue.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the latest accepted queue period, or zero when reset.
    pub fn period(&self) -> u64 {
        self.period
    }

    /// Returns the larger of the last queued period and the supplied chain size.
    pub fn syncing_period(&self, pbft_chain_size: u64) -> u64 {
        self.period.max(pbft_chain_size)
    }

    /// Returns the last queued hash if its period is current. Otherwise returns the chain hash.
    pub fn last_block_hash_or_chain(&self, current_period: u64, chain_last_hash: H256) -> H256 {
        self.entries
            .back()
            .filter(|entry| entry.period >= current_period)
            .map(|entry| entry.block_hash)
            .unwrap_or(chain_last_hash)
    }

    /// Returns processable queue size under legacy cert-vote visibility rules.
    ///
    /// The tail entry is hidden when no side-car cert votes are available,
    /// because its cert votes may arrive only in a subsequent queued block.
    pub fn size(&self) -> usize {
        if !self.last_block_cert_vote_rlps.is_empty() || self.entries.is_empty() {
            self.entries.len()
        } else {
            self.entries.len().saturating_sub(1)
        }
    }

    /// Returns true when no period-data entries are queued.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Clears all queue metadata and resets period state.
    pub fn clear(&mut self) {
        self.period = 0;
        self.entries.clear();
        self.last_block_cert_vote_rlps.clear();
    }

    /// Returns one coherent queue snapshot using supplied PBFT-chain facts.
    pub fn snapshot(
        &self,
        pbft_chain_size: u64,
        current_period: u64,
        chain_last_hash: H256,
    ) -> PeriodDataQueueSnapshot {
        PeriodDataQueueSnapshot {
            period: self.period(),
            syncing_period: self.syncing_period(pbft_chain_size),
            last_block_hash_or_chain: self
                .last_block_hash_or_chain(current_period, chain_last_hash),
            size: self.size(),
            empty: self.is_empty(),
        }
    }

    /// Attempts to admit one complete period-data queue request.
    ///
    /// Rejected period sequencing leaves the queue unchanged. Accepted chain
    /// advancement may clear stale entries before appending the request.
    /// Checked period arithmetic overflow is returned as an error.
    pub fn push(
        &mut self,
        request: PeriodDataQueuePushRequest,
    ) -> Result<PeriodDataQueuePushOutcome> {
        let PeriodDataQueuePushRequest {
            entry,
            max_pbft_size,
            current_block_cert_vote_rlps,
        } = request;
        let entry_period = entry.period;
        let expected_next_period = std::cmp::max(self.period, max_pbft_size)
            .checked_add(1)
            .ok_or_else(|| anyhow!("period data queue next-period calculation overflowed"))?;
        let empty_queue_backfill_period = max_pbft_size.checked_add(2);

        let queue_empty_backfill =
            self.entries.is_empty() && Some(entry_period) == empty_queue_backfill_period;
        if entry_period != expected_next_period && !queue_empty_backfill {
            return Ok(PeriodDataQueuePushOutcome {
                accepted: false,
                clear_existing: false,
                expected_next_period,
                actual_period: entry_period,
                current_period: self.period,
                effective_size: self.size(),
            });
        }

        let clear_existing = max_pbft_size > self.period && !self.entries.is_empty();
        if clear_existing {
            self.entries.clear();
        }

        self.period = entry_period;
        self.entries.push_back(entry);
        self.last_block_cert_vote_rlps = current_block_cert_vote_rlps;

        Ok(PeriodDataQueuePushOutcome {
            accepted: true,
            clear_existing,
            expected_next_period,
            actual_period: entry_period,
            current_period: self.period,
            effective_size: self.size(),
        })
    }

    /// Removes the front entry even if it has no cert votes. Check `size()` first to
    /// process only certified entries. An empty queue is an error.
    pub fn pop(&mut self) -> Result<PeriodDataQueuePopPlan> {
        let Some(entry) = self.entries.pop_front() else {
            return Err(anyhow!("cannot pop from empty period data queue"));
        };

        let next = self.entries.front();
        let use_last = next.is_none();
        let cert_votes = match next {
            Some(next) => next.previous_cert_vote_rlps.clone(),
            None => {
                self.period = 0;
                std::mem::take(&mut self.last_block_cert_vote_rlps)
            }
        };
        Ok(Self::pop_plan(
            entry,
            cert_votes,
            use_last,
            self.period,
            self.size(),
        ))
    }

    /// Copies the first certified entry without consuming it or copying the rest of the queue.
    pub(crate) fn certified_front(&self) -> Option<PeriodDataQueuePopPlan> {
        let size = self.size();
        if size == 0 {
            return None;
        }
        let entry = self.entries.front()?.clone();
        let next = self.entries.get(1);
        let use_last = next.is_none();
        let cert_votes = match next {
            Some(next) => next.previous_cert_vote_rlps.clone(),
            None => self.last_block_cert_vote_rlps.clone(),
        };
        Some(Self::pop_plan(
            entry,
            cert_votes,
            use_last,
            if use_last { 0 } else { self.period },
            size - 1,
        ))
    }

    pub(crate) fn certified_front_matches(
        &self,
        expected: &PeriodDataQueuePopPlan,
    ) -> Option<bool> {
        if self.size() == 0 {
            return None;
        }
        let entry = self.entries.front()?;
        let cert_votes = match self.entries.get(1) {
            Some(next) => &next.previous_cert_vote_rlps,
            None => &self.last_block_cert_vote_rlps,
        };
        Some(
            entry.period == expected.entry_period
                && entry.source_peer_id == expected.source_peer_id
                && entry.sync_generation == expected.sync_generation
                && entry.period_data_rlp == expected.period_data_rlp
                && *cert_votes == expected.cert_vote_rlps,
        )
    }

    fn pop_plan(
        entry: PeriodDataQueueEntryRef,
        cert_vote_rlps: Vec<Vec<u8>>,
        use_last_block_cert_votes: bool,
        current_period: u64,
        effective_size: usize,
    ) -> PeriodDataQueuePopPlan {
        PeriodDataQueuePopPlan {
            period_data_rlp: entry.period_data_rlp,
            source_peer_id: entry.source_peer_id,
            sync_generation: entry.sync_generation,
            entry_period: entry.period,
            block_hash: entry.block_hash,
            prev_block_hash: entry.prev_block_hash,
            pivot_hash: entry.pivot_hash,
            final_chain_hash: entry.final_chain_hash,
            reward_vote_hashes: entry.reward_vote_hashes,
            pillar_vote_rlps: entry.pillar_vote_rlps,
            transaction_rlps: entry.transaction_rlps,
            cert_vote_rlps,
            previous_cert_vote_rlps: entry.previous_cert_vote_rlps,
            dag_transaction_hashes: entry.dag_transaction_hashes,
            period_data_transaction_hashes: entry.period_data_transaction_hashes,
            period_data_transaction_identities: entry.period_data_transaction_identities,
            previous_cert_votes_present: entry.previous_cert_votes_present,
            previous_cert_first_vote_has_weight: entry.previous_cert_first_vote_has_weight,
            pillar_votes_present: entry.pillar_votes_present,
            extra_data_present: entry.extra_data_present,
            extra_data_pillar_block_hash_present: entry.extra_data_pillar_block_hash_present,
            use_last_block_cert_votes,
            current_period,
            effective_size,
        }
    }

    /// Returns the last queued entry metadata, if any.
    pub fn last_entry(&self) -> Option<PeriodDataQueueEntryRef> {
        self.entries.back().cloned()
    }

    /// Removes queued entries with period lower than `period`.
    ///
    /// This intentionally preserves legacy behavior: only front entries are
    /// removed, while `period` and last-cert-vote payload availability are left intact.
    /// Returns number of queue entries removed from the live metadata deque.
    pub fn clean_old_data(&mut self, period: u64) -> usize {
        let mut removed = 0usize;
        while self
            .entries
            .front()
            .map(|entry| entry.period < period)
            .unwrap_or(false)
        {
            if self.entries.pop_front().is_some() {
                removed += 1;
            }
        }
        removed
    }
}

#[cfg(test)]
mod tests;
