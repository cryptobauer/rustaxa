//! Bounded packet measurements for the local validator dashboard.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{
            AtomicU64, AtomicUsize,
            Ordering::{Acquire, Relaxed, Release},
        },
    },
    time::Instant,
};

mod dispatch;
pub use dispatch::{PacketDispatch, packet_class};

use crate::{events::PacketSource, packet::PacketType};

const LANES: [u32; 2] = [5, 6];
const KINDS: [(PacketType, &str); 14] = {
    use PacketType::*;
    [
        (VotePacket, "VotePacket"),
        (GetNextVotesSyncPacket, "GetNextVotesSyncPacket"),
        (VotesBundlePacket, "VotesBundlePacket"),
        (DagBlockPacket, "DagBlockPacket"),
        (DagSyncPacket, "DagSyncPacket"),
        (TransactionPacket, "TransactionPacket"),
        (StatusPacket, "StatusPacket"),
        (GetPbftSyncPacket, "GetPbftSyncPacket"),
        (PbftSyncPacket, "PbftSyncPacket"),
        (GetDagSyncPacket, "GetDagSyncPacket"),
        (PillarVotePacket, "PillarVotePacket"),
        (GetPillarVotesBundlePacket, "GetPillarVotesBundlePacket"),
        (PillarVotesBundlePacket, "PillarVotesBundlePacket"),
        (PbftBlocksBundlePacket, "PbftBlocksBundlePacket"),
    ]
};
const ROWS: usize = LANES.len() * KINDS.len();
const SAMPLE_LIMIT: usize = 128;
const STAGE_LIMIT: usize = 24;
const REFERENCE_LIMIT: usize = 8;
const SAMPLE_EVERY: u64 = 16;

macro_rules! outcomes {
    ($($name:ident => $label:literal),+ $(,)?) => {
        /// Stable packet decisions counted independently of trace sampling.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum PacketOutcome {
            $(#[doc = $label] $name),+
        }

        impl PacketOutcome {
            const ALL: [Self; [$(stringify!($name)),+].len()] = [$(Self::$name),+];

            /// Returns all decision kinds for benchmark reconciliation.
            #[cfg(feature = "packet_pipeline_bench")]
            pub const fn all() -> &'static [Self] {
                &Self::ALL
            }

            /// Returns the decision label used in snapshots.
            pub const fn label(self) -> &'static str {
                match self { $(Self::$name => $label),+ }
            }
        }
    };
}

outcomes! {
    ReaderSession => "reader_session_rejected",
    ReaderDeepSync => "reader_deep_sync",
    ReaderPressure => "reader_pressure",
    OversizedControl => "oversized_control",
    QueueRejected => "queue_rejected",
    DispatchDeepSync => "dispatch_deep_sync",
    DispatchSession => "dispatch_session_rejected",
    DispatchQueryError => "dispatch_query_error",
    PayloadError => "payload_error",
    HandlerError => "handler_error",
    Unsupported => "unsupported_packet",
    StatusRejected => "status_rejected",
    DomainAccepted => "domain_accepted",
    DomainIgnored => "domain_ignored",
    DomainMalformed => "domain_malformed",
    DomainRejected => "domain_rejected",
    DomainSyncRequested => "domain_sync_requested",
    DomainSyncComplete => "domain_sync_complete",
    DomainSyncStopped => "domain_sync_stopped",
    DomainDuplicate => "domain_duplicate",
    DomainError => "domain_error",
    SessionDisconnectRequested => "session_disconnect_requested",
    Interrupted => "capture_interrupted",
}

#[derive(Default)]
struct Counters {
    received: AtomicU64,
    admitted: AtomicU64,
    outbound: AtomicU64,
    outcomes: [AtomicU64; PacketOutcome::ALL.len()],
}

#[derive(Clone, Copy, Default)]
struct TrafficCounts {
    received: u64,
    outbound: u64,
}

/// Fixed-size counters and bounded samples. Writers never wait for a snapshot.
pub struct PacketCollector {
    rows: [Counters; ROWS],
    queue_depth: [AtomicUsize; 3],
    next_receipt: AtomicU64,
    capture_drops: AtomicU64,
    in_flight: AtomicUsize,
    traces: Mutex<VecDeque<PacketTrace>>,
    previous: Mutex<Option<(Instant, [TrafficCounts; ROWS])>>,
}

/// Packet measurements for one dashboard sample.
pub struct PacketSnapshot {
    /// Milliseconds since the preceding sample, or zero for the first sample.
    pub interval_ms: u64,
    /// Queue depth in high, medium and low priority order.
    pub queue_depth: [usize; 3],
    /// Number of lost samples or truncated traces.
    pub capture_drops: u64,
    /// Maximum number of retained packet traces.
    pub sample_limit: usize,
    /// Counters for each packet kind and capability version.
    pub rows: Vec<PacketRow>,
    /// Recent sampled paths, oldest first.
    pub traces: Vec<PacketTrace>,
}

/// Packet counts for one kind, version and priority.
pub struct PacketRow {
    /// Stable tarcap packet kind.
    pub kind: &'static str,
    /// Negotiated tarcap version.
    pub version: u32,
    /// Queue priority (zero is high).
    pub priority: usize,
    /// Number received before reader gates.
    pub received: u64,
    /// Number received since the preceding sample.
    pub received_delta: u64,
    /// Number stored and admitted to the scheduler queue.
    pub admitted: u64,
    /// Number of complete writes by the socket writer.
    pub outbound: u64,
    /// Number of complete socket writes since the preceding sample.
    pub outbound_delta: u64,
    /// Cumulative counts by decision label.
    pub outcomes: BTreeMap<&'static str, u64>,
}

/// A sampled packet path with no retained payload.
#[derive(Clone)]
pub struct PacketTrace {
    /// Authenticated sender, session, version and packet ID.
    pub source: PacketSource,
    /// Stable tarcap packet kind.
    pub kind: &'static str,
    /// Queue priority (zero is high).
    pub priority: usize,
    /// Terminal outcome.
    pub outcome: &'static str,
    /// False when a stage was lost or the trace was interrupted.
    pub complete: bool,
    /// Stages in start order.
    pub stages: Vec<PacketStage>,
    /// Distinct objects observed by the handler, in observation order.
    pub references: Vec<PacketObjectReference>,
    /// Additional observations that did not fit.
    pub references_omitted: usize,
}

/// An identifier read by a sampled packet's handler.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PacketObjectReference {
    /// DAG block hash.
    Dag([u8; 32]),
    /// Transaction hash.
    Transaction([u8; 32]),
    /// PBFT block identity observed in the packet.
    Pbft {
        /// Period of the observed block.
        period: u64,
        /// Hash of the observed block.
        hash: [u8; 32],
    },
}

/// Exact destination of a send correlated to a sampled input.
#[derive(Clone)]
pub struct PacketDestination {
    /// Packet kind passed to the transport.
    pub kind: PacketType,
    /// Destination identity and session selected by the caller.
    pub peer: crate::peers::PeerRef,
}

/// One observed packet handoff or a span of work.
#[derive(Clone)]
pub struct PacketStage {
    /// Component where work started.
    pub from: &'static str,
    /// Component that received or performed the work.
    pub to: &'static str,
    /// Decision observed at the end of the span.
    pub decision: &'static str,
    /// Monotonic microseconds from receipt to the start.
    pub start_us: u64,
    /// Monotonic microseconds from receipt to the end.
    pub end_us: u64,
    /// Index of the enclosing stage, if present.
    pub parent: Option<usize>,
    /// Destination of a correlated local send.
    pub outbound: Option<Box<PacketDestination>>,
}

impl Default for PacketCollector {
    fn default() -> Self {
        Self {
            rows: Default::default(),
            queue_depth: Default::default(),
            next_receipt: AtomicU64::new(0),
            capture_drops: AtomicU64::new(0),
            in_flight: AtomicUsize::new(0),
            traces: Mutex::new(VecDeque::with_capacity(SAMPLE_LIMIT)),
            previous: Mutex::new(None),
        }
    }
}

impl PacketCollector {
    /// Reads counters, consumes the delta interval and copies recent samples.
    pub fn snapshot(&self) -> PacketSnapshot {
        let mut previous = self
            .previous
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        let mut traffic = [TrafficCounts::default(); ROWS];
        let interval_ms = previous.as_ref().map_or(0, |(at, _)| {
            u64::try_from(now.duration_since(*at).as_millis()).unwrap_or(u64::MAX)
        });
        let rows = LANES
            .into_iter()
            .flat_map(|version| {
                KINDS
                    .into_iter()
                    .filter_map(|(kind, name)| {
                        let row = row_index(version, kind)?;
                        let counters = &self.rows[row];
                        // Read later packet stages first. Their release counters make
                        // the corresponding earlier stages visible before we read them.
                        let outcomes = PacketOutcome::ALL
                            .into_iter()
                            .filter_map(|outcome| {
                                let count = counters.outcomes[outcome as usize].load(Acquire);
                                (count > 0).then_some((outcome.label(), count))
                            })
                            .collect();
                        let admitted = counters.admitted.load(Acquire);
                        let count = counters.received.load(Relaxed);
                        let outbound = counters.outbound.load(Relaxed);
                        traffic[row] = TrafficCounts {
                            received: count,
                            outbound,
                        };
                        // Keep v5 protocol violations visible if a v5 session sends this message ID.
                        if version == 5
                            && kind == PacketType::PbftBlocksBundlePacket
                            && count == 0
                            && outbound == 0
                        {
                            return None;
                        }
                        Some(PacketRow {
                            kind: name,
                            version,
                            priority: priority(kind),
                            received: count,
                            received_delta: previous
                                .as_ref()
                                .map_or(0, |(_, before)| count.wrapping_sub(before[row].received)),
                            admitted,
                            outbound,
                            outbound_delta: previous.as_ref().map_or(0, |(_, before)| {
                                outbound.wrapping_sub(before[row].outbound)
                            }),
                            outcomes,
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        *previous = Some((now, traffic));
        PacketSnapshot {
            interval_ms,
            queue_depth: self.queue_depth.each_ref().map(|depth| depth.load(Relaxed)),
            capture_drops: self.capture_drops.load(Relaxed),
            sample_limit: SAMPLE_LIMIT,
            rows,
            traces: self
                .traces
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .cloned()
                .collect(),
        }
    }

    pub(crate) fn receive(self: &Arc<Self>, source: &PacketSource) -> Option<PacketCapture> {
        let row = row_index(source.capability_version, source.packet_type)?;
        let count = self.rows[row].received.fetch_add(1, Relaxed);
        if !count.is_multiple_of(SAMPLE_EVERY) {
            return None;
        }
        if self
            .in_flight
            .try_update(Relaxed, Relaxed, |count| {
                (count < SAMPLE_LIMIT).then_some(count + 1)
            })
            .is_err()
        {
            self.capture_drops.fetch_add(1, Relaxed);
            return None;
        }
        let mut source = source.clone();
        // Early exits never acquire a scheduler ID. Reserve the high half for their receipts.
        source.packet_id = self.next_receipt.fetch_add(1, Relaxed) | (1 << 63);
        Some(PacketCapture {
            collector: self.clone(),
            receipt: Instant::now(),
            trace: Some(PacketTrace {
                priority: priority(source.packet_type),
                kind: KINDS[row % KINDS.len()].1,
                source,
                outcome: PacketOutcome::Interrupted.label(),
                complete: true,
                stages: Vec::with_capacity(STAGE_LIMIT),
                references: Vec::new(),
                references_omitted: 0,
            }),
            queue_entered: None,
        })
    }

    pub(crate) fn admitted(&self, source: &PacketSource, depth: usize) {
        if let Some(row) = row_index(source.capability_version, source.packet_type) {
            self.rows[row].admitted.fetch_add(1, Release);
        }
        self.set_depth(priority(source.packet_type), depth);
    }

    pub(crate) fn set_depth(&self, lane: usize, depth: usize) {
        self.queue_depth[lane].store(depth, Relaxed);
    }

    pub(crate) fn outbound(&self, version: u32, kind: PacketType) {
        if let Some(row) = row_index(version, kind) {
            self.rows[row].outbound.fetch_add(1, Relaxed);
        }
    }

    /// Counts a decision even when the packet has no sampled path.
    pub fn outcome(&self, source: &PacketSource, decision: PacketOutcome) {
        self.outcome_for(source.capability_version, source.packet_type, decision);
    }

    pub(crate) fn outcome_for(&self, version: u32, kind: PacketType, decision: PacketOutcome) {
        if let Some(row) = row_index(version, kind) {
            self.rows[row].outcomes[decision as usize].fetch_add(1, Release);
        }
    }

    fn publish(&self, trace: PacketTrace) {
        if let Ok(mut traces) = self.traces.try_lock() {
            if traces.len() == SAMPLE_LIMIT {
                traces.pop_front();
            }
            traces.push_back(trace);
        } else {
            self.capture_drops.fetch_add(1, Relaxed);
        }
    }
}

fn row_index(version: u32, kind: PacketType) -> Option<usize> {
    let lane = match version {
        5 => 0,
        6 => 1,
        _ => return None,
    };
    let id = usize::from(u8::from(kind));
    let index = match id {
        1..=3 => id - 1,
        5..=7 => id - 2,
        9..=16 => id - 3,
        _ => return None,
    };
    debug_assert_eq!(KINDS[index].0, kind);
    Some(lane * KINDS.len() + index)
}

pub(crate) fn priority(kind: PacketType) -> usize {
    match u8::from(kind) {
        1..=3 => 0,
        5..=7 => 1,
        _ => 2,
    }
}

/// A sampled receipt carried with its owned event through the queue.
pub struct PacketCapture {
    collector: Arc<PacketCollector>,
    receipt: Instant,
    trace: Option<PacketTrace>,
    queue_entered: Option<Instant>,
}

impl PacketCapture {
    pub(crate) fn reject(mut self, outcome: PacketOutcome) {
        let to = if outcome == PacketOutcome::QueueRejected {
            "packet_queue"
        } else {
            "reader_gate"
        };
        self.stage("socket_reader", to, outcome.label(), self.receipt, None);
        self.finish(outcome);
    }

    pub(crate) fn enqueued(&mut self, packet_id: u64) {
        self.trace
            .as_mut()
            .expect("active capture")
            .source
            .packet_id = packet_id;
        self.stage(
            "socket_reader",
            "packet_queue",
            "admitted",
            self.receipt,
            None,
        );
        self.queue_entered = Some(Instant::now());
    }

    pub(crate) fn dequeued(&mut self) {
        if let Some(start) = self.queue_entered.take() {
            self.stage("packet_queue", "scheduler", "dequeued", start, None);
        }
    }

    /// Returns the exact scheduler packet ID for matching a synchronous effect.
    pub fn packet_id(&self) -> u64 {
        self.trace
            .as_ref()
            .expect("active capture")
            .source
            .packet_id
    }

    /// Checks the full identity of the packet that owns the capture.
    pub fn matches_source(&self, source: &PacketSource) -> bool {
        &self.trace.as_ref().expect("active capture").source == source
    }

    /// Records an observed identifier without modifying the packet disposition.
    pub fn record_reference(&mut self, reference: PacketObjectReference) {
        let trace = self.trace.as_mut().expect("active capture");
        if trace.references.contains(&reference) {
            return;
        }
        if trace.references.len() == REFERENCE_LIMIT {
            trace.references_omitted = trace.references_omitted.saturating_add(1);
        } else {
            trace.references.push(reference);
        }
    }

    /// Adds a stage at the current time and returns its index.
    pub fn stage(
        &mut self,
        from: &'static str,
        to: &'static str,
        decision: &'static str,
        start: Instant,
        parent: Option<usize>,
    ) -> Option<usize> {
        self.timed_stage(from, to, decision, start..Instant::now(), parent)
    }

    /// Adds a completed span with caller-measured start and end times.
    pub fn timed_stage(
        &mut self,
        from: &'static str,
        to: &'static str,
        decision: &'static str,
        time: std::ops::Range<Instant>,
        parent: Option<usize>,
    ) -> Option<usize> {
        let trace = self.trace.as_mut().expect("active capture");
        if trace.stages.len() == STAGE_LIMIT {
            if trace.complete {
                trace.complete = false;
                self.collector.capture_drops.fetch_add(1, Relaxed);
            }
            return None;
        }
        let micros = |at: Instant| {
            u64::try_from(at.saturating_duration_since(self.receipt).as_micros())
                .unwrap_or(u64::MAX)
        };
        let index = trace.stages.len();
        trace.stages.push(PacketStage {
            from,
            to,
            decision,
            start_us: micros(time.start),
            end_us: micros(time.end),
            parent,
            outbound: None,
        });
        Some(index)
    }

    /// Attaches the exact target of a correlated send to an existing stage.
    pub fn record_destination(
        &mut self,
        index: usize,
        kind: PacketType,
        peer: &crate::peers::PeerRef,
    ) {
        self.trace.as_mut().expect("active capture").stages[index].outbound =
            Some(Box::new(PacketDestination {
                kind,
                peer: peer.clone(),
            }));
    }

    /// Updates the terminal time and decision of an open stage.
    pub fn end_stage(&mut self, index: usize, decision: &'static str) {
        let stage = &mut self.trace.as_mut().expect("active capture").stages[index];
        stage.decision = decision;
        stage.end_us = u64::try_from(self.receipt.elapsed().as_micros()).unwrap_or(u64::MAX);
    }

    /// Publishes the sampled path once the final disposition is known.
    pub fn finish(mut self, outcome: PacketOutcome) {
        if let Some(mut trace) = self.trace.take() {
            trace.outcome = outcome.label();
            self.collector.publish(trace);
        }
    }
}

impl Drop for PacketCapture {
    fn drop(&mut self) {
        self.collector.in_flight.fetch_sub(1, Relaxed);
        if let Some(mut trace) = self.trace.take() {
            trace.complete = false;
            self.collector.capture_drops.fetch_add(1, Relaxed);
            self.collector.publish(trace);
        }
    }
}

#[cfg(test)]
mod tests;
