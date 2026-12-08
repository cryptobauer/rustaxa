//! Fixed metric labels for peer ingress and deferred sync writes.

use super::{Counter, Export, Gauge, Histogram};

macro_rules! labels {
    ($name:ident { $($variant:ident => $label:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[repr(usize)]
        pub enum $name { $($variant),+ }

        impl $name {
            pub const LABELS: [&'static str; [$(stringify!($variant)),+].len()] = [$($label),+];
            pub const COUNT: usize = Self::LABELS.len();

            pub const fn label(self) -> &'static str {
                Self::LABELS[self as usize]
            }
        }
    };
}

labels!(PacketClass {
    Vote => "vote",
    VoteRequest => "next_votes_request",
    Votes => "votes",
    DagBlock => "dag_block",
    DagSync => "dag_sync",
    Transaction => "transaction",
    Status => "status",
    PbftSyncRequest => "pbft_sync_request",
    PbftSync => "pbft_sync",
    DagSyncRequest => "dag_sync_request",
    PillarVote => "pillar_vote",
    PillarVotesRequest => "pillar_votes_request",
    PillarVotes => "pillar_votes",
    PbftBlocks => "pbft_blocks",
    Other => "other",
});

labels!(PacketLane { High => "high", Medium => "medium", Low => "low" });

labels!(QueueOutcome {
    Enqueued => "enqueued",
    Dispatched => "dispatched",
    SlotLimit => "slot_limit",
    ByteLimit => "byte_limit",
    StoreError => "store_error",
    Cancelled => "cancelled",
    DeepSync => "dispatch_deep_sync",
    Session => "dispatch_session_rejected",
    QueryError => "dispatch_query_error",
    PayloadError => "payload_error",
    HandlerError => "handler_error",
    Unsupported => "unsupported_packet",
    StatusRejected => "status_rejected",
    Accepted => "domain_accepted",
    Ignored => "domain_ignored",
    Malformed => "domain_malformed",
    Rejected => "domain_rejected",
    SyncRequested => "domain_sync_requested",
    SyncComplete => "domain_sync_complete",
    SyncStopped => "domain_sync_stopped",
    Duplicate => "domain_duplicate",
    DomainError => "domain_error",
});

labels!(OwnerPhase { Wait => "dispatch_to_owner", Active => "active" });

labels!(WriterOutcome {
    Enqueued => "enqueued",
    Written => "written",
    Failed => "failed",
    Cancelled => "cancelled",
    Rejected => "rejected",
    JobLimit => "job_limit",
    ByteLimit => "byte_limit",
    TransportLimit => "transport_limit",
    SessionExpired => "session_expired",
    Busy => "busy",
    WorkerUnavailable => "worker_unavailable",
    Slow => "slow",
    Recovered => "recovered",
    SlowEnded => "slow_ended",
});

labels!(WriterPhase {
    Reservation => "reservation",
    WorkerWait => "worker_wait",
    Writing => "writing",
});

labels!(ResponseFallback {
    NoSocket => "no_socket",
    JobLimit => "job_limit",
    ByteLimit => "byte_limit",
    Small => "small_response",
    Continuation => "effect_continuation",
    Ineligible => "ineligible_effect",
    TransportLimit => "transport_limit",
});

labels!(PeerTransactionOutcome {
    Decoded => "decoded",
    Fresh => "fresh",
    Known => "known",
    Unprocessed => "unprocessed",
    ChainIdMismatch => "chain_id_mismatch",
    InvalidGas => "invalid_gas",
    IntrinsicGas => "intrinsic_gas",
    Signature => "invalid_signature",
    GasPrice => "gas_price_too_low",
    Overflow => "pool_overflow",
    PoolRejected => "pool_rejected",
    MemberError => "member_error",
    Unclassified => "unclassified",
});

labels!(PeerTransactionPacketOutcome {
    Received => "received",
    Processed => "processed",
    Malformed => "malformed",
    TooLarge => "too_large",
    MemberRejected => "member_rejected",
    Error => "error",
});

const fn single<const N: usize>(labels: [&'static str; N]) -> [[&'static str; 1]; N] {
    let mut rows = [[""]; N];
    let mut i = 0;
    while i < N {
        rows[i] = [labels[i]];
        i += 1;
    }
    rows
}

const fn pair<const N: usize, const A: usize, const B: usize>(
    first: [&'static str; A],
    second: [&'static str; B],
) -> [[&'static str; 2]; N] {
    assert!(N == A * B);
    let mut rows = [[""; 2]; N];
    let mut i = 0;
    while i < N {
        rows[i] = [first[i / B], second[i % B]];
        i += 1;
    }
    rows
}

const QUEUE_ROWS: usize = PacketClass::COUNT * QueueOutcome::COUNT;

const fn queue_labels() -> [[&'static str; 2]; QUEUE_ROWS] {
    let mut rows = [[""; 2]; QUEUE_ROWS];
    let mut index = 0;
    while index < QUEUE_ROWS {
        rows[index] = [
            PacketClass::LABELS[index % PacketClass::COUNT],
            QueueOutcome::LABELS[index / PacketClass::COUNT],
        ];
        index += 1;
    }
    rows
}

/// Returns the queue counter row for a class and outcome.
pub const fn queue_row(class: PacketClass, outcome: QueueOutcome) -> usize {
    outcome as usize * PacketClass::COUNT + class as usize
}
pub static PACKET_QUEUE: Counter<QUEUE_ROWS, 2> = Counter::new_sparse(
    "rustaxa_peer_packet_queue_events_total",
    "Packet queue events by class and outcome. Each dispatched packet has one terminal outcome.",
    ["class", "outcome"],
    queue_labels(),
);

pub fn queue_event(class: PacketClass, outcome: QueueOutcome) {
    PACKET_QUEUE.increment(queue_row(class, outcome));
}

pub static PACKET_RESIDENCE: Histogram<{ PacketLane::COUNT }> = Histogram::new(
    "rustaxa_peer_packet_queue_residence_seconds",
    "Sampled time from enqueue to dequeue by scheduler lane.",
    ["lane"],
    single(PacketLane::LABELS),
);

pub static PACKET_DEPTH: Gauge<{ PacketLane::COUNT }> = Gauge::new(
    "rustaxa_peer_packet_queue_depth",
    "Packets waiting in each scheduler lane.",
    ["lane"],
    single(PacketLane::LABELS),
);

pub static PACKET_PEAK: Gauge<{ PacketLane::COUNT }> = Gauge::new(
    "rustaxa_peer_packet_queue_peak_depth",
    "Highest number of waiting packets measured in each scheduler lane.",
    ["lane"],
    single(PacketLane::LABELS),
);

const OWNER_ROWS: usize = PacketClass::COUNT * OwnerPhase::COUNT;
pub static PACKET_OWNER_TIME: Histogram<OWNER_ROWS, 2> = Histogram::new(
    "rustaxa_peer_packet_owner_seconds",
    "Sampled time from dispatch to application acquisition and inside the application.",
    ["class", "phase"],
    pair(PacketClass::LABELS, OwnerPhase::LABELS),
);

pub const fn owner_row(class: PacketClass, phase: OwnerPhase) -> usize {
    class as usize * OwnerPhase::COUNT + phase as usize
}

pub static DEFERRED_WRITES: Counter<{ WriterOutcome::COUNT }> = Counter::new(
    "rustaxa_peer_deferred_write_events_total",
    "Deferred sync packet write events. Written means the local socket write completed.",
    ["outcome"],
    single(WriterOutcome::LABELS),
);

labels!(SyncWriteClass { PbftSync => "pbft_sync", PbftBlocks => "pbft_blocks" });
const WRITER_ROWS: usize = SyncWriteClass::COUNT * WriterPhase::COUNT;
pub static DEFERRED_WRITE_TIME: Histogram<WRITER_ROWS, 2> = Histogram::new(
    "rustaxa_peer_deferred_write_seconds",
    "Elapsed time for each phase of a deferred sync packet write.",
    ["class", "phase"],
    pair(SyncWriteClass::LABELS, WriterPhase::LABELS),
);

pub const fn writer_row(class: SyncWriteClass, phase: WriterPhase) -> usize {
    class as usize * WriterPhase::COUNT + phase as usize
}

pub static DEFERRED_RESPONSE_FALLBACKS: Counter<{ ResponseFallback::COUNT }> = Counter::new(
    "rustaxa_peer_deferred_response_fallbacks_total",
    "Sync responses sent through the synchronous path by reason.",
    ["reason"],
    single(ResponseFallback::LABELS),
);

labels!(RelayFallback {
    Jobs => "jobs",
    Bytes => "bytes",
    PeerJobs => "peer_jobs",
    Session => "session",
});

pub static DEFERRED_RELAY_FALLBACKS: Counter<{ RelayFallback::COUNT }> = Counter::new(
    "rustaxa_peer_deferred_relay_fallbacks_total",
    "Relay effects sent through the synchronous path by reason.",
    ["reason"],
    single(RelayFallback::LABELS),
);

pub static DEFERRED_EFFECT_CANCELLATIONS: Counter<2> = Counter::new(
    "rustaxa_peer_deferred_effect_cancellations_total",
    "Deferred send effects cancelled before submission to a socket writer.",
    ["class"],
    [["sync"], ["relay"]],
);

labels!(RelayClass {
    Vote => "vote",
    TransactionGossip => "transaction_gossip",
    DagGossip => "dag_gossip",
});

labels!(RelayPhase { Wait => "wait_for_writer", Writing => "writing" });

const RELAY_ROWS: usize = RelayClass::COUNT * RelayPhase::COUNT;
pub static DEFERRED_RELAY_TIME: Histogram<RELAY_ROWS, 2> = Histogram::new(
    "rustaxa_peer_deferred_relay_seconds",
    "Sampled time from relay retention to writer start and spent in local socket writes.",
    ["class", "phase"],
    pair(RelayClass::LABELS, RelayPhase::LABELS),
);

pub const fn relay_row(class: RelayClass, phase: RelayPhase) -> usize {
    class as usize * RelayPhase::COUNT + phase as usize
}

pub static DEFERRED_USAGE: Gauge<4> = Gauge::new(
    "rustaxa_peer_deferred_write_usage",
    "Current or peak usage of deferred sync packet write reservations.",
    ["resource"],
    [["jobs"], ["bytes"], ["peak_jobs"], ["peak_bytes"]],
);

pub static DEFERRED_OLDEST: Gauge<1, 0> = Gauge::new(
    "rustaxa_peer_deferred_write_oldest_milliseconds",
    "Age in milliseconds of the oldest reserved sync packet write at the last scheduler pass.",
    [],
    [[]],
);

pub static PEER_TRANSACTION_MEMBERS: Counter<{ PeerTransactionOutcome::COUNT }> = Counter::new(
    "rustaxa_peer_transaction_members_total",
    "Full transaction members decoded from peer packets and their admission outcomes.",
    ["outcome"],
    single(PeerTransactionOutcome::LABELS),
);

pub static PEER_TRANSACTION_PACKETS: Counter<{ PeerTransactionPacketOutcome::COUNT }> =
    Counter::new(
        "rustaxa_peer_transaction_packets_total",
        "Peer transaction packets received at the transaction handler and packet outcomes.",
        ["outcome"],
        single(PeerTransactionPacketOutcome::LABELS),
    );

pub static FAMILIES: &[&dyn Export] = &[
    &PACKET_QUEUE,
    &PACKET_RESIDENCE,
    &PACKET_DEPTH,
    &PACKET_PEAK,
    &PACKET_OWNER_TIME,
    &DEFERRED_WRITES,
    &DEFERRED_WRITE_TIME,
    &DEFERRED_RESPONSE_FALLBACKS,
    &DEFERRED_RELAY_FALLBACKS,
    &DEFERRED_RELAY_TIME,
    &DEFERRED_EFFECT_CANCELLATIONS,
    &DEFERRED_USAGE,
    &DEFERRED_OLDEST,
    &PEER_TRANSACTION_MEMBERS,
    &PEER_TRANSACTION_PACKETS,
];

/// Selects approximately one in sixteen scheduler IDs without a fixed residue.
#[inline]
pub const fn sample_packet(packet_id: u64) -> bool {
    packet_id.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 60 == 9
}

mod owner;
pub use owner::{OwnerTiming, with_packet_dispatch};

mod relay;
pub use relay::RelayTiming;

pub mod transaction_batch;
