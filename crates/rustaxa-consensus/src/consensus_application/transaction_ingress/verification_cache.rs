//! Reuse signed envelope decoding for identical input bytes.
//! Admission still checks the transaction against the current chain and pool.

use std::hash::{BuildHasher, RandomState};
use std::sync::Mutex;

use crate::transaction::admission::SignedAdmission;
use anyhow::Result;
use rustaxa_types::{LegacyTransactionEnvelope, validator_signals::network::transaction_batch};

const WAYS: usize = 4;
const SET_COUNT: usize = 2_048 / WAYS;
const MAX_ENTRY_BUFFER_BYTES: usize = 4_096;

/// Counts member lookups and retained allocations for one application.
#[cfg(any(feature = "packet_pipeline_bench", test))]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TransactionVerificationCacheStats {
    /// Members whose exact bytes matched a verified envelope.
    pub hits: u64,
    /// Members that required decoding, including oversized input and failed verification.
    pub misses: u64,
    /// Envelopes replaced by a different verified member.
    pub evictions: u64,
    /// Verified envelopes now in the cache.
    pub retained_entries: usize,
    /// Bytes in all retained envelopes, including both buffer capacities.
    pub retained_bytes: usize,
    /// Bytes in the allocated slot table.
    pub table_bytes: usize,
}

/// Retains only the result of signed legacy decoding for this application's lifetime.
pub(in crate::consensus_application) struct TransactionVerificationCache {
    pub(in crate::consensus_application) dag: super::super::dag_ingress::NativeBatch,
    hash: RandomState,
    state: Mutex<CacheState>,
}

struct CacheState {
    sets: Box<[CacheSet; SET_COUNT]>,
    #[cfg(any(feature = "packet_pipeline_bench", test))]
    stats: TransactionVerificationCacheStats,
}

#[derive(Default)]
struct CacheSet {
    entries: [Option<Box<LegacyTransactionEnvelope>>; WAYS],
}

impl CacheSet {
    fn find(&mut self, bytes: &[u8]) -> Option<&LegacyTransactionEnvelope> {
        let position = self
            .entries
            .iter()
            .position(|slot| slot.as_ref().is_some_and(|entry| entry.rlp == bytes))?;
        self.entries[..=position].rotate_right(1);
        self.entries[0].as_deref()
    }

    fn insertion_index(&self, hash: usize) -> usize {
        // Keep the most recent entry. Spread eviction across the older
        // entries so a scan just over capacity does not evict every subsequent hit.
        self.entries
            .iter()
            .position(Option::is_none)
            .unwrap_or(WAYS - 1 - ((hash / SET_COUNT) % (WAYS - 1)))
    }
}

impl Default for TransactionVerificationCache {
    fn default() -> Self {
        Self {
            dag: Default::default(),
            hash: RandomState::new(),
            state: Mutex::new(CacheState {
                sets: Box::new(std::array::from_fn(|_| CacheSet::default())),
                #[cfg(any(feature = "packet_pipeline_bench", test))]
                stats: TransactionVerificationCacheStats {
                    table_bytes: size_of::<[CacheSet; SET_COUNT]>(),
                    ..TransactionVerificationCacheStats::default()
                },
            }),
        }
    }
}

impl TransactionVerificationCache {
    pub(in crate::consensus_application) fn set_index(&self, bytes: &[u8]) -> usize {
        self.hash.hash_one(bytes) as usize % SET_COUNT
    }

    /// Reads verified facts for exact bytes without changing packet cache eviction order.
    pub(in crate::consensus_application) fn lookup(
        &self,
        bytes: &[u8],
    ) -> Option<LegacyTransactionEnvelope> {
        if bytes.len() > MAX_ENTRY_BUFFER_BYTES {
            return None;
        }
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let set = &state.sets[self.set_index(bytes)];
        set.entries
            .iter()
            .flatten()
            .find(|entry| entry.rlp == bytes)
            .map(|entry| (**entry).clone())
    }

    #[cfg(test)]
    fn decode(&self, bytes: &[u8]) -> Result<LegacyTransactionEnvelope> {
        self.decode_packet(bytes).map(|(tx, _)| tx)
    }

    pub(super) fn decode_packet(
        &self,
        bytes: &[u8],
    ) -> Result<(LegacyTransactionEnvelope, Option<SignedAdmission>)> {
        if bytes.len() > MAX_ENTRY_BUFFER_BYTES {
            #[cfg(any(feature = "packet_pipeline_bench", test))]
            {
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                state.stats.misses += 1;
            }
            transaction_batch::verified_cache(false);
            return SignedAdmission::decode_packet(bytes);
        }

        let hash = self.hash.hash_one(bytes) as usize;
        let index = hash % SET_COUNT;
        {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            if let Some(envelope) = state.sets[index].find(bytes).cloned() {
                #[cfg(any(feature = "packet_pipeline_bench", test))]
                {
                    state.stats.hits += 1;
                }
                transaction_batch::verified_cache(true);
                // A hit can follow failed admission. Only fresh regular decoding
                // supplies a proof for the independent execution cache.
                return Ok((envelope, None));
            }
            #[cfg(any(feature = "packet_pipeline_bench", test))]
            {
                state.stats.misses += 1;
            }
        }

        transaction_batch::verified_cache(false);
        let (envelope, proof) = SignedAdmission::decode_packet(bytes)?;
        if envelope.signature_valid
            && envelope.sender.is_some()
            && envelope.rlp.len() + envelope.data.len() <= MAX_ENTRY_BUFFER_BYTES
        {
            self.remember(hash, &envelope);
        }
        Ok((envelope, proof))
    }

    fn remember(&self, hash: usize, envelope: &LegacyTransactionEnvelope) {
        let retained = Box::new(envelope.clone());
        if retained.rlp.capacity() + retained.data.capacity() > MAX_ENTRY_BUFFER_BYTES {
            return;
        }
        #[cfg(any(feature = "packet_pipeline_bench", test))]
        let retained_bytes = envelope_bytes(&retained);

        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let set = &mut state.sets[hash % SET_COUNT];
        // Another caller can fill this slot while decoding runs outside the lock.
        if set.find(&retained.rlp).is_some() {
            return;
        }
        let position = set.insertion_index(hash);
        set.entries[..=position].rotate_right(1);
        let evicted = set.entries[0].replace(retained);
        #[cfg(any(feature = "packet_pipeline_bench", test))]
        {
            state.stats.retained_bytes += retained_bytes;
            if let Some(evicted) = evicted.as_deref() {
                state.stats.evictions += 1;
                state.stats.retained_bytes -= envelope_bytes(evicted);
            } else {
                state.stats.retained_entries += 1;
            }
        }
        drop(state);
        drop(evicted);
    }

    #[cfg(any(feature = "packet_pipeline_bench", test))]
    pub(in crate::consensus_application) fn stats(&self) -> TransactionVerificationCacheStats {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .stats
    }
}

#[cfg(any(feature = "packet_pipeline_bench", test))]
fn envelope_bytes(envelope: &LegacyTransactionEnvelope) -> usize {
    size_of::<LegacyTransactionEnvelope>() + envelope.rlp.capacity() + envelope.data.capacity()
}

#[cfg(test)]
mod tests;
