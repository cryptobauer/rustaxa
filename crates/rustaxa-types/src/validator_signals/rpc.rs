//! Signals from RPC transport and application coordination.

use std::cell::Cell;

use super::{Counter, Export, Gauge, Histogram, ValueHistogram};

std::thread_local! {
    static REQUEST_ID: Cell<Option<u64>> = const { Cell::new(None) };
}

pub fn request_id() -> Option<u64> {
    REQUEST_ID.get()
}

/// Exposes the diagnostic request identity only for a synchronous call.
pub fn with_request_id<T>(id: u64, call: impl FnOnce() -> T) -> T {
    struct Restore(Option<u64>);

    impl Drop for Restore {
        fn drop(&mut self) {
            REQUEST_ID.set(self.0);
        }
    }

    let _restore = Restore(REQUEST_ID.replace(Some(id)));
    call()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RpcClass {
    Submit,
    ReceiptBatch,
    Other,
}

impl RpcClass {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Submit => "submit",
            Self::ReceiptBatch => "receipt_batch",
            Self::Other => "other",
        }
    }
}

const RPC_CLASSES: [[&str; 1]; 3] = [
    [RpcClass::Submit.name()],
    [RpcClass::ReceiptBatch.name()],
    [RpcClass::Other.name()],
];

pub static CONNECTION_QUEUE: Histogram<1, 0> = Histogram::new(
    "rustaxa_rpc_http_connection_queue_seconds",
    "Time from socket accept to first poll of the HTTP connection task",
    [],
    [[]],
);
pub static CONNECTION_QUEUE_BY_CLASS: Histogram<3> = Histogram::new(
    "rustaxa_rpc_http_connection_queue_by_class_seconds",
    "Time from socket accept to first poll by the class of the parsed HTTP request",
    ["class"],
    RPC_CLASSES,
);
pub static DISPATCH_DELAY: Histogram<3> = Histogram::new(
    "rustaxa_rpc_http_dispatch_delay_seconds",
    "Time from parsing the JSON-RPC request to first registered method entry on the same worker",
    ["class"],
    RPC_CLASSES,
);
pub static ACTIVE_METHOD: Histogram<3> = Histogram::new(
    "rustaxa_rpc_http_active_method_seconds",
    "Time spent in each registered method body by HTTP request class",
    ["class"],
    RPC_CLASSES,
);
pub static REPLY_COMPLETION: Histogram<3> = Histogram::new(
    "rustaxa_rpc_http_reply_completion_seconds",
    "Time from reply construction to observed local socket flush by request class",
    ["class"],
    RPC_CLASSES,
);
pub static REPLY_OUTCOMES: Counter<9, 2> = Counter::new(
    "rustaxa_rpc_http_reply_outcomes_total",
    "Local reply completion or loss after construction by request class",
    ["class", "outcome"],
    [
        ["submit", "flushed"],
        ["submit", "write_failed"],
        ["submit", "unflushed"],
        ["receipt_batch", "flushed"],
        ["receipt_batch", "write_failed"],
        ["receipt_batch", "unflushed"],
        ["other", "flushed"],
        ["other", "write_failed"],
        ["other", "unflushed"],
    ],
);
pub static PRE_DISPATCH_END: Counter<3> = Counter::new(
    "rustaxa_rpc_http_pre_dispatch_end_total",
    "HTTP connections or requests that ended before RPC parsing",
    ["stage"],
    [
        ["before_headers"],
        ["body_read_failed"],
        ["body_read_cancelled"],
    ],
);
pub static RECEIPT_BATCH_SIZE: ValueHistogram<1, 0> = ValueHistogram::new(
    "rustaxa_rpc_http_receipt_batch_size",
    "Parsed receipt queries per HTTP batch",
    [],
    [[]],
);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubmitOutcome {
    Accepted,
    Rejected,
    FailedBeforeDecision,
}

impl SubmitOutcome {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
            Self::FailedBeforeDecision => "failed_before_decision",
        }
    }
}

pub static SUBMIT_PARSED: Counter<1, 0> = Counter::new(
    "rustaxa_rpc_http_submit_parsed_total",
    "Parsed HTTP JSON-RPC entries naming eth_sendRawTransaction",
    [],
    [[]],
);
pub static SUBMIT_UNFINISHED: Gauge<1, 0> = Gauge::new(
    "rustaxa_rpc_http_submit_unfinished",
    "Parsed HTTP submit entries awaiting their admission outcome",
    [],
    [[]],
);
pub static SUBMIT_OUTCOMES: Counter<3> = Counter::new(
    "rustaxa_rpc_http_submit_outcomes_total",
    "Terminal admission outcomes for parsed HTTP submit entries",
    ["outcome"],
    [
        [SubmitOutcome::Accepted.name()],
        [SubmitOutcome::Rejected.name()],
        [SubmitOutcome::FailedBeforeDecision.name()],
    ],
);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GateClass {
    Other,
    Submit,
    Publication,
    FinalizedHead,
    HistoricalBlock,
    Receipt,
}

impl GateClass {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Other => "other",
            Self::Submit => "submit",
            Self::Publication => "publication",
            Self::FinalizedHead => "finalized_head",
            Self::HistoricalBlock => "historical_block",
            Self::Receipt => "receipt",
        }
    }
}

const GATE_CLASSES: [[&str; 1]; 6] = [
    [GateClass::Other.name()],
    [GateClass::Submit.name()],
    [GateClass::Publication.name()],
    [GateClass::FinalizedHead.name()],
    [GateClass::HistoricalBlock.name()],
    [GateClass::Receipt.name()],
];
const GATE_OUTCOMES: [[&str; 2]; 18] = [
    ["other", "acquired"],
    ["other", "unavailable"],
    ["other", "error"],
    ["submit", "acquired"],
    ["submit", "unavailable"],
    ["submit", "error"],
    ["publication", "acquired"],
    ["publication", "unavailable"],
    ["publication", "error"],
    ["finalized_head", "acquired"],
    ["finalized_head", "unavailable"],
    ["finalized_head", "error"],
    ["historical_block", "acquired"],
    ["historical_block", "unavailable"],
    ["historical_block", "error"],
    ["receipt", "acquired"],
    ["receipt", "unavailable"],
    ["receipt", "error"],
];
pub static GATE_WAIT: Histogram<18, 2> = Histogram::new(
    "rustaxa_application_gate_wait_seconds",
    "Elapsed time of application gate acquisition attempts, including failed attempts",
    ["caller", "outcome"],
    GATE_OUTCOMES,
);
pub static GATE_ACTIVE: Gauge<6> = Gauge::new(
    "rustaxa_application_gate_active",
    "Current instrumented application gate holds by owner operation",
    ["owner"],
    GATE_CLASSES,
);
pub static GATE_HOLD: Histogram<6> = Histogram::new(
    "rustaxa_application_gate_hold_seconds",
    "Elapsed time from acquisition to release of the application gate",
    ["owner"],
    GATE_CLASSES,
);
pub static RECEIPT_READ: Counter<2> = Counter::new(
    "rustaxa_application_receipt_reads_total",
    "Receipt queries that completed under a gate reservation or returned an error",
    ["outcome"],
    [["gated"], ["unavailable_or_error"]],
);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PublicationPhase {
    Preparation,
    PrimaryIntent,
    ConcreteDurability,
    Finalization,
    Install,
}

impl PublicationPhase {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Preparation => "preparation",
            Self::PrimaryIntent => "primary_intent",
            Self::ConcreteDurability => "concrete_durability",
            Self::Finalization => "finalization",
            Self::Install => "install",
        }
    }
}

pub static PUBLICATION_ACTIVE: Gauge<5> = Gauge::new(
    "rustaxa_application_publication_phase_active",
    "Current certified publication phases",
    ["phase"],
    [
        [PublicationPhase::Preparation.name()],
        [PublicationPhase::PrimaryIntent.name()],
        [PublicationPhase::ConcreteDurability.name()],
        [PublicationPhase::Finalization.name()],
        [PublicationPhase::Install.name()],
    ],
);
pub static PUBLICATION_PHASE: Histogram<10, 2> = Histogram::new(
    "rustaxa_application_publication_phase_seconds",
    "Elapsed time in each exclusive certified publication phase",
    ["phase", "outcome"],
    [
        ["preparation", "completed"],
        ["preparation", "failed"],
        ["primary_intent", "completed"],
        ["primary_intent", "failed"],
        ["concrete_durability", "completed"],
        ["concrete_durability", "failed"],
        ["finalization", "completed"],
        ["finalization", "failed"],
        ["install", "completed"],
        ["install", "failed"],
    ],
);

pub static FAMILIES: &[&dyn Export] = &[
    &CONNECTION_QUEUE,
    &CONNECTION_QUEUE_BY_CLASS,
    &DISPATCH_DELAY,
    &ACTIVE_METHOD,
    &REPLY_COMPLETION,
    &REPLY_OUTCOMES,
    &PRE_DISPATCH_END,
    &RECEIPT_BATCH_SIZE,
    &SUBMIT_PARSED,
    &SUBMIT_UNFINISHED,
    &SUBMIT_OUTCOMES,
    &GATE_WAIT,
    &GATE_HOLD,
    &GATE_ACTIVE,
    &RECEIPT_READ,
    &PUBLICATION_PHASE,
    &PUBLICATION_ACTIVE,
];

#[cfg(target_os = "linux")]
pub fn thread_cpu_ns() -> Option<u64> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: The clock call writes to the provided timespec.
    let result = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    (result == 0).then_some(time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64)
}

#[cfg(not(target_os = "linux"))]
pub fn thread_cpu_ns() -> Option<u64> {
    None
}
