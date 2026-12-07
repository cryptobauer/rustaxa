//! Optional thread CPU measurements for transaction packet admission.

use std::cell::RefCell;

use serde_json::{Value, json};

/// A transaction admission stage measured on the scheduler thread.
#[derive(Clone, Copy)]
pub enum TxStage {
    Decode,
    CurrentHead,
    AccountFacts,
    DurableLocation,
    Admission,
    Effects,
    PacketDecode,
    AccountPrimary,
    AccountConcrete,
}

const STAGES: &[&str] = &[
    "member_decode_lookup",
    "current_head",
    "account_facts",
    "durable_location",
    "live_admission",
    "effect_construction",
    "packet_decode",
    "account_primary",
    "account_concrete",
];

#[derive(Clone, Copy, Default)]
struct Cost {
    calls: u64,
    samples: u64,
    cpu_ns: u64,
    allocations: u64,
    allocated_bytes: u64,
}

/// Cumulative stage measurements from one scheduler thread.
#[derive(Clone, Default)]
pub struct TransactionCostReport {
    costs: [Cost; STAGES.len()],
}

impl TransactionCostReport {
    /// Returns the measurements added after the earlier snapshot.
    pub fn since(&self, before: &Self) -> Self {
        Self {
            costs: std::array::from_fn(|index| {
                let after = self.costs[index];
                let before = before.costs[index];
                Cost {
                    calls: after.calls - before.calls,
                    samples: after.samples - before.samples,
                    cpu_ns: after.cpu_ns - before.cpu_ns,
                    allocations: after.allocations - before.allocations,
                    allocated_bytes: after.allocated_bytes - before.allocated_bytes,
                }
            }),
        }
    }

    /// Returns per-stage call counts, CPU sample counts, and CPU nanoseconds.
    pub fn to_json(&self) -> Value {
        Value::Object(
            STAGES
                .iter()
                .zip(&self.costs)
                .map(|(&name, cost)| {
                    (
                        name.to_owned(),
                        json!({
                            "calls": cost.calls,
                            "samples": cost.samples,
                            "cpu_ns": cost.cpu_ns,
                                "allocations": cost.allocations,
                                "allocated_bytes": cost.allocated_bytes,
                        }),
                    )
                })
                .collect(),
        )
    }
}

/// Reads cumulative allocation calls and requested bytes for one thread.
pub type AllocationClock = fn() -> [u64; 2];

pub(crate) struct StageStart {
    time: Option<u64>,
    allocation: Option<[u64; 2]>,
}

struct Trace {
    clock: fn() -> Option<u64>,
    allocation_clock: Option<AllocationClock>,
    report: TransactionCostReport,
}

thread_local! {
    static TRACE: RefCell<Option<Trace>> = const { RefCell::new(None) };
}

/// Enables attribution for the current scheduler thread.
pub fn enable(clock: fn() -> Option<u64>, allocation_clock: Option<AllocationClock>) {
    TRACE.replace(Some(Trace {
        clock,
        allocation_clock,
        report: TransactionCostReport::default(),
    }));
}

/// Returns the current thread's cumulative measurements.
pub fn report() -> TransactionCostReport {
    TRACE.with_borrow(|trace| {
        trace
            .as_ref()
            .map(|trace| trace.report.clone())
            .unwrap_or_default()
    })
}

impl Trace {
    fn allocation(&self) -> Option<[u64; 2]> {
        self.allocation_clock.map(|clock| clock())
    }
}

pub(crate) fn start_stage() -> Option<StageStart> {
    TRACE.with_borrow(|trace| {
        trace.as_ref().map(|trace| StageStart {
            allocation: trace.allocation(),
            time: (trace.clock)(),
        })
    })
}

pub(crate) fn finish_stage(stage: TxStage, start: Option<StageStart>) {
    TRACE.with_borrow_mut(|trace| {
        if let Some((trace, start)) = trace.as_mut().zip(start) {
            let end = (trace.clock)();
            let allocation = trace.allocation();
            let cost = &mut trace.report.costs[stage as usize];
            cost.calls += 1;
            if let Some((start, end)) = start.time.zip(end) {
                cost.samples += 1;
                cost.cpu_ns += end.saturating_sub(start);
            }
            if let Some((before, after)) = start.allocation.zip(allocation) {
                cost.allocations += after[0].saturating_sub(before[0]);
                cost.allocated_bytes += after[1].saturating_sub(before[1]);
            }
        }
    });
}
