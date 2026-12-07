//! Measures DAG proof reuse and calculation on the current benchmark thread.

use std::{cell::Cell, time::Instant};

/// Proof activity during one measurement scope.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DagProofSample {
    /// Number of exact matches that supplied a valid proof result.
    pub cache_hits: u64,
    /// Number of proof computations, including invalid proofs.
    pub proof_calls: u64,
    /// Total elapsed time in proof computation.
    pub proof_wall_ns: u64,
}

thread_local! {
    static SAMPLE: Cell<Option<DagProofSample>> = const { Cell::new(None) };
}

/// Starts a proof sample on the calling thread.
pub fn start() {
    SAMPLE.set(Some(DagProofSample::default()));
}

/// Returns the proof sample and stops collection on the calling thread.
pub fn finish() -> DagProofSample {
    SAMPLE.replace(None).unwrap_or_default()
}

pub(super) fn record_hit() {
    if let Some(mut sample) = SAMPLE.get() {
        sample.cache_hits += 1;
        SAMPLE.set(Some(sample));
    }
}

pub(super) fn measure_proof<T>(verify: impl FnOnce() -> T) -> T {
    let Some(mut sample) = SAMPLE.get() else {
        return verify();
    };
    let start = Instant::now();
    let result = verify();
    sample.proof_calls += 1;
    sample.proof_wall_ns += start.elapsed().as_nanos() as u64;
    SAMPLE.set(Some(sample));
    result
}
