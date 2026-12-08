//! Collects proof work for one sampled peer transaction batch on its admission thread.

use std::{cell::RefCell, collections::HashSet, time::Instant};

use super::sample_packet;
use crate::validator_signals::{Event, capture_enabled, record};

#[derive(Default)]
struct Work {
    senders: HashSet<[u8; 20]>,
    verification_hits: u64,
    verification_misses: u64,
    state_lookups: u64,
    proofs: u64,
    proofs_reused: u64,
    nodes_fetched: u64,
    hashes_checked: u64,
    node_fetch_ns: u64,
    hash_ns: u64,
    finalized_state: Option<(u64, [u8; 32])>,
}

thread_local! {
    static BATCH: RefCell<Option<Work>> = const { RefCell::new(None) };
}

fn observe(update: impl FnOnce(&mut Work)) {
    if capture_enabled() {
        BATCH.with_borrow_mut(|work| {
            if let Some(work) = work {
                update(work);
            }
        });
    }
}

fn elapsed_ns(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// Owns the active batch sample. Finishes the sample on ordinary and early returns.
pub struct BatchProbe {
    id: u64,
    start: Instant,
    previous: Option<Work>,
}

impl BatchProbe {
    /// Arms capture for the same fixed packet sample used by dispatch timing.
    pub fn start(id: u64) -> Option<Self> {
        (sample_packet(id) && capture_enabled()).then(|| Self {
            id,
            start: Instant::now(),
            previous: BATCH.replace(Some(Work::default())),
        })
    }
}

impl Drop for BatchProbe {
    fn drop(&mut self) {
        if let Some(work) = BATCH.replace(self.previous.take()) {
            record(|| {
                let event = Event::new("network", "peer_transaction_batch")
                    .sampled()
                    .number("packet_id", self.id)
                    .number("elapsed_ns", elapsed_ns(self.start))
                    .number("distinct_senders", work.senders.len() as u64)
                    .number("verification_hits", work.verification_hits)
                    .number("verification_misses", work.verification_misses)
                    .number("state_lookups", work.state_lookups)
                    .number("proofs", work.proofs)
                    .number("proof_reuses", work.proofs_reused)
                    .number("nodes_fetched", work.nodes_fetched)
                    .number("hashes_checked", work.hashes_checked)
                    .number("node_fetch_ns", work.node_fetch_ns)
                    .number("hash_ns", work.hash_ns);
                if let Some((period, root)) = work.finalized_state {
                    event.number("period", period).digest("state_root", root)
                } else {
                    event
                }
            });
        }
    }
}

/// Counts the result of the exact-byte verification cache lookup.
#[inline]
pub fn verified_cache(hit: bool) {
    observe(|work| {
        if hit {
            work.verification_hits += 1;
        } else {
            work.verification_misses += 1;
        }
    });
}

/// Adds one recovered sender without retaining it in the event.
#[inline]
pub fn sender(sender: [u8; 20]) {
    observe(|work| {
        work.senders.insert(sender);
    });
}

/// Counts a concrete state lookup, after the packet-local account shortcut.
#[inline]
pub fn state_lookup() {
    observe(|work| work.state_lookups += 1);
}

/// Identifies the finalized state used for a path proof and counts the attempt.
#[inline]
pub fn proof(period: u64, root: [u8; 32]) {
    observe(|work| {
        work.proofs += 1;
        work.finalized_state = Some((period, root));
    });
}

/// Counts reuse of an authenticated account, branch, or child reference.
#[inline]
pub fn proof_reused() {
    observe(|work| work.proofs_reused += 1);
}

/// Starts optional per-node timing only while a batch is sampled.
#[inline]
pub fn node_work_start() -> Option<Instant> {
    (capture_enabled() && BATCH.with_borrow(Option::is_some)).then(Instant::now)
}

/// Records one physical node fetch and its elapsed time.
#[inline]
pub fn node_fetched(start: Option<Instant>) {
    if let Some(start) = start {
        observe(|work| {
            work.nodes_fetched += 1;
            work.node_fetch_ns += elapsed_ns(start);
        });
    }
}

/// Records one commitment hash and its elapsed time.
#[inline]
pub fn node_hashed(start: Option<Instant>) {
    if let Some(start) = start {
        observe(|work| {
            work.hashes_checked += 1;
            work.hash_ns += elapsed_ns(start);
        });
    }
}
