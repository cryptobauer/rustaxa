//! Projects observed validator state into the bounded dashboard snapshot.

use rustaxa_consensus::{DagBlockObservation, DagBlockView};
use rustaxa_execution::production_owner::{
    ProductionQueryClient, socket_host::ProductionNetworkHost,
};
use rustaxa_network::telemetry::{PacketCollector, PacketObjectReference, PacketSnapshot};
use rustaxa_public_api::dashboard_service::DashboardService;
use rustaxa_types::dashboard::{DetailRequest, DetailStatus};
use rustaxa_types::dashboard_replay::{ReplayKey, ReplayKind, ReplayStatus};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const BLOCK_LIMIT: usize = 128;
const TIP_LIMIT: usize = DagBlockObservation::TIP_LIMIT;
const HISTORY_PERIOD_LIMIT: u64 = 4;
const ACTIVITY_LIMIT: usize = 32;
const OBSERVATION_LIMIT: usize = 256;
const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const GAP_WINDOW: Duration = Duration::from_secs(60);

pub(super) struct Dashboard {
    pub(super) listener: DashboardService,
    pub(super) packets: Arc<PacketCollector>,
    pub(super) observations: Arc<Observations>,
    state: Mutex<State>,
    validator: String,
    chain_id: u64,
    instance: String,
}

pub(super) struct Observations {
    sender: SyncSender<Observation>,
    wallets: Box<[[u8; 20]]>,
    drops: AtomicU64,
}

enum Observation {
    Dag(Block, Instant, u64),
    Finalized(u64, [u8; 32], u64),
}

struct Block {
    hash: [u8; 32],
    level: u64,
    author: [u8; 20],
    pivot: [u8; 32],
    tips: Vec<[u8; 32]>,
    omitted_tips: usize,
    transaction_count: usize,
    origin: &'static str,
}

struct State {
    next_sample: Instant,
    sequence: u64,
    receiver: Receiver<Observation>,
    blocks: VecDeque<Block>,
    dag_omitted: u64,
    dag_periods_skipped: u64,
    activity: VecDeque<Value>,
    activity_id: u64,
    last_local_dag: Option<Instant>,
    gaps: VecDeque<(Instant, u64)>,
    last_history_period: u64,
}

impl Observations {
    pub(super) fn peer_dag(&self, block: &DagBlockObservation, historical: bool) {
        self.observe_block(Block {
            hash: block.hash,
            level: block.level,
            author: block.author,
            pivot: block.pivot,
            tips: block.tips.iter().map(|tip| tip.0).collect(),
            omitted_tips: block.omitted_tips,
            transaction_count: block.transaction_count,
            origin: block_origin(block.author, &self.wallets, false, historical),
        });
    }

    pub(super) fn dag(&self, block: &DagBlockView, produced: bool, historical: bool) {
        self.observe_block(Block::from_view(block, &self.wallets, produced, historical));
    }

    fn observe_block(&self, block: Block) {
        self.send(Observation::Dag(block, Instant::now(), wall_ms()));
    }

    pub(super) fn finalized(&self, period: u64, hash: [u8; 32]) {
        self.send(Observation::Finalized(period, hash, wall_ms()));
    }

    fn send(&self, observation: Observation) {
        if self.sender.try_send(observation).is_err() {
            self.drops.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Dashboard {
    pub(super) fn bind(
        port: u16,
        chain_id: u64,
        validator: [u8; 20],
        wallets: Box<[[u8; 20]]>,
        query: impl Fn(DetailRequest) -> anyhow::Result<(DetailStatus, Value)> + Send + Sync + 'static,
        replay: impl Fn(
            ReplayKey,
            ReplayKind,
            &(dyn Fn() -> bool + Sync),
        ) -> anyhow::Result<(ReplayStatus, Value)>
        + Send
        + Sync
        + 'static,
    ) -> anyhow::Result<Self> {
        let instance = format!("{}-{}", std::process::id(), wall_ms());
        let listener = DashboardService::bind(port, &instance, query, replay).map_err(|error| {
            anyhow::anyhow!("Cannot bind dashboard at 127.0.0.1:{port}: {error}")
        })?;
        let (sender, receiver) = sync_channel(OBSERVATION_LIMIT);
        Ok(Self {
            listener,
            packets: Arc::default(),
            observations: Arc::new(Observations {
                sender,
                wallets,
                drops: AtomicU64::new(0),
            }),
            state: Mutex::new(State {
                next_sample: Instant::now(),
                sequence: 0,
                receiver,
                blocks: VecDeque::with_capacity(BLOCK_LIMIT),
                dag_omitted: 0,
                dag_periods_skipped: 0,
                activity: VecDeque::with_capacity(ACTIVITY_LIMIT),
                activity_id: 0,
                last_local_dag: None,
                gaps: VecDeque::with_capacity(62),
                last_history_period: 0,
            }),
            validator: hex_id(validator),
            chain_id,
            instance,
        })
    }

    pub(super) fn poll(
        &self,
        host: &ProductionNetworkHost,
        finalized: impl FnOnce() -> (u64, Option<Instant>),
        query: &ProductionQueryClient,
    ) {
        let mut state = self.state.lock().expect("dashboard state");
        let now = Instant::now();
        if now < state.next_sample {
            return;
        }
        state.next_sample = now + SAMPLE_INTERVAL;
        let (period, last_finalized) = finalized();
        let peers = host.dashboard_peer_sample();
        let target = peers.and_then(|(_, target)| target);
        let gap = target.map(|target| target.saturating_sub(period));
        let gap_change = state.record_gap(now, gap);
        let pbft = query.consensus_live_status().ok().map(
            |status| json!({ "period": status.period, "round": status.round, "step": status.step }),
        );
        state.drain();
        let first_period = period.saturating_sub(HISTORY_PERIOD_LIMIT - 1).max(1);
        if state.last_history_period < first_period - 1 {
            state.dag_periods_skipped += first_period - 1 - state.last_history_period;
            state.last_history_period = first_period - 1;
        }
        let mut dag_history_unavailable = false;
        for historical_period in state.last_history_period.saturating_add(1)..=period {
            match query.finalized_dag_block_window(historical_period, BLOCK_LIMIT) {
                Ok((blocks, omitted)) => {
                    state.last_history_period = historical_period;
                    state.dag_omitted += u64::try_from(omitted).unwrap_or(u64::MAX);
                    for block in blocks {
                        let block =
                            Block::from_view(&block, &self.observations.wallets, false, true);
                        state.record_block(block, now, 0);
                    }
                }
                Err(_) => {
                    dag_history_unavailable = true;
                    break;
                }
            }
        }
        let age = |time: Instant| millis(now.saturating_duration_since(time));
        let sampled_at = Instant::now();
        let sampled_at_ms = wall_ms();
        state.sequence += 1;
        let value = json!({
            "schema": 1, "instance": self.instance, "sequence": state.sequence,
            "sampled_at_ms": sampled_at_ms, "chain_id": self.chain_id, "validator": self.validator,
            "finalized_period": period, "last_finalized_age_ms": last_finalized.map(age),
            "peer_count": peers.map(|(count, _)| count), "peer_target_period": target,
            "gap": gap, "gap_change": gap_change.map(|(change, _)| change),
            "gap_window_ms": gap_change.map(|(_, window)| window),
            "last_local_dag_age_ms": state.last_local_dag.map(age),
            "pbft": pbft,
            "dag": state.blocks.iter().map(Block::json).collect::<Vec<_>>(),
            "dag_omitted": state.dag_omitted, "dag_periods_skipped": state.dag_periods_skipped,
            "dag_history_unavailable": dag_history_unavailable, "activity": state.activity,
            "observation_drops": self.observations.drops.load(Ordering::Relaxed),
            "packets": packet_json(self.packets.snapshot(), &self.instance),
        });
        if let Ok(bytes) = serde_json::to_vec(&value)
            && !self.listener.publish(bytes, sampled_at)
        {
            tracing::warn!(target: "rustaxa::validator", "Dashboard snapshot exceeds size limit");
        }
    }
}

impl State {
    fn drain(&mut self) {
        for _ in 0..OBSERVATION_LIMIT {
            match self.receiver.try_recv() {
                Ok(Observation::Dag(block, seen, at_ms)) => {
                    self.record_block(block, seen, at_ms);
                }
                Ok(Observation::Finalized(period, hash, at_ms)) => {
                    self.record_activity("finalized", Some(period), None, hash, at_ms);
                }
                Err(_) => break,
            }
        }
    }

    fn record_block(&mut self, block: Block, seen: Instant, at_ms: u64) {
        let position = self.blocks.iter().position(|old| old.hash == block.hash);
        if position.is_some_and(|index| self.blocks[index].origin == "local_production") {
            return;
        }
        if block.origin == "local_production" {
            self.last_local_dag = Some(seen);
            self.record_activity("local_dag", None, Some(block.level), block.hash, at_ms);
        }
        if let Some(position) = position {
            if matches!(block.origin, "local_production" | "local_historical") {
                self.blocks[position].origin = block.origin;
            }
        } else {
            let position = self
                .blocks
                .partition_point(|old| (old.level, old.hash) < (block.level, block.hash));
            self.blocks.insert(position, block);
            if self.blocks.len() > BLOCK_LIMIT {
                self.blocks.pop_front();
                self.dag_omitted += 1;
            }
        }
    }

    fn record_gap(&mut self, now: Instant, gap: Option<u64>) -> Option<(i128, u64)> {
        let Some(gap) = gap else {
            self.gaps.clear();
            return None;
        };
        while self
            .gaps
            .front()
            .is_some_and(|(time, _)| now.duration_since(*time) > GAP_WINDOW)
        {
            self.gaps.pop_front();
        }
        let change = self.gaps.front().map(|(time, previous)| {
            let change = i128::from(gap) - i128::from(*previous);
            (
                change.clamp(i128::from(i64::MIN), i128::from(i64::MAX)),
                millis(now.duration_since(*time)),
            )
        });
        self.gaps.push_back((now, gap));
        change
    }

    fn record_activity(
        &mut self,
        kind: &str,
        period: Option<u64>,
        level: Option<u64>,
        hash: [u8; 32],
        at_ms: u64,
    ) {
        if self.activity.len() == ACTIVITY_LIMIT {
            self.activity.pop_front();
        }
        self.activity_id += 1;
        self.activity.push_back(json!({
            "id": self.activity_id, "kind": kind, "period": period, "level": level,
            "hash": hex_id(hash), "at_ms": at_ms,
        }));
    }
}

impl Block {
    fn from_view(
        block: &DagBlockView,
        wallets: &[[u8; 20]],
        produced: bool,
        historical: bool,
    ) -> Self {
        Self {
            hash: block.hash,
            level: block.level,
            author: block.sender,
            pivot: block.pivot,
            tips: block.tips.iter().take(TIP_LIMIT).copied().collect(),
            omitted_tips: block.tips.len().saturating_sub(TIP_LIMIT),
            transaction_count: block.transactions.len(),
            origin: block_origin(block.sender, wallets, produced, historical),
        }
    }

    fn json(&self) -> Value {
        json!({
            "hash": hex_id(self.hash), "level": self.level, "author": hex_id(self.author),
            "pivot": hex_id(self.pivot), "tips": self.tips.iter().map(hex_id).collect::<Vec<_>>(),
            "omitted_tips": self.omitted_tips, "transaction_count": self.transaction_count,
            "origin": self.origin,
        })
    }
}

fn block_origin(
    author: [u8; 20],
    wallets: &[[u8; 20]],
    produced: bool,
    historical: bool,
) -> &'static str {
    if produced {
        "local_production"
    } else if !wallets.contains(&author) {
        "remote"
    } else if historical {
        "local_historical"
    } else {
        "local_author"
    }
}

fn packet_json(snapshot: PacketSnapshot, instance: &str) -> Value {
    let rows = snapshot
        .rows
        .iter()
        .map(|row| {
            json!({
                "kind": row.kind, "version": row.version, "priority": row.priority,
                "received": row.received, "received_delta": row.received_delta,
                "admitted": row.admitted, "outbound": row.outbound,
                "outbound_delta": row.outbound_delta, "outcomes": row.outcomes,
            })
        })
        .collect::<Vec<_>>();
    let traces = snapshot.traces.iter().map(|trace| {
        let source = &trace.source;
        let session = source.peer.session.0;
        let packet = source.packet_id;
        let stages = trace.stages.iter().map(|stage| {
            let mut value = json!({
                "from": stage.from, "to": stage.to, "decision": stage.decision,
                "start_us": stage.start_us, "end_us": stage.end_us, "parent": stage.parent,
            });
            if let Some(outbound) = &stage.outbound {
                value["outbound"] = json!({
                    "kind": format!("{:?}", outbound.kind),
                    "peer": hex_id(outbound.peer.node.0.0),
                    "session": outbound.peer.session.0.to_string(),
                });
            }
            value
        }).collect::<Vec<_>>();
        let references = trace.references.iter().map(|reference| match reference {
            PacketObjectReference::Dag(hash) => json!({"kind": "dag", "hash": hex_id(hash)}),
            PacketObjectReference::Transaction(hash) => json!({"kind": "transaction", "hash": hex_id(hash)}),
            PacketObjectReference::Pbft { period, hash } => {
                json!({"kind": "pbft", "period": period.to_string(), "hash": hex_id(hash)})
            }
        }).collect::<Vec<_>>();
        json!({
            "id": format!("{instance}:{session}:{packet}"), "peer": hex_id(source.peer.node.0.0),
            "session": session.to_string(), "packet_id": packet.to_string(),
            "kind": trace.kind, "version": source.capability_version, "priority": trace.priority,
            "outcome": trace.outcome, "complete": trace.complete, "stages": stages,
            "references": references, "references_omitted": trace.references_omitted,
        })
    }).collect::<Vec<_>>();
    json!({
        "interval_ms": snapshot.interval_ms, "queue_depth": snapshot.queue_depth,
        "capture_drops": snapshot.capture_drops, "sample_limit": snapshot.sample_limit,
        "rows": rows, "traces": traces,
    })
}

fn hex_id(bytes: impl AsRef<[u8]>) -> String {
    format!("0x{}", hex::encode(bytes))
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn wall_ms() -> u64 {
    millis(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_preserves_references_and_cannot_replace_local_production() {
        let dashboard = Dashboard::bind(
            0,
            1,
            [1; 20],
            Box::new([[1; 20], [8; 20]]),
            |_| unreachable!(),
            |_, _, _| unreachable!(),
        )
        .unwrap();
        let mut state = dashboard.state.lock().unwrap();
        let view = DagBlockView {
            hash: [2; 32],
            sender: [8; 20],
            level: 9,
            pivot: [3; 32],
            tips: vec![[4; 32]; TIP_LIMIT + 1],
            transactions: vec![[5; 32]],
            ..DagBlockView::default()
        };
        dashboard.observations.dag(&view, false, true);
        state.drain();
        assert_eq!(state.blocks[0].origin, "local_historical");
        assert!(state.last_local_dag.is_none());
        assert_eq!(state.blocks[0].omitted_tips, 1);
        assert_eq!(state.blocks[0].pivot, [3; 32]);

        dashboard.observations.dag(&view, true, false);
        dashboard.observations.dag(&view, false, true);
        dashboard.observations.dag(&view, true, false);
        state.drain();
        assert_eq!(state.blocks.len(), 1);
        assert_eq!(state.activity.len(), 1);
        assert!(state.last_local_dag.is_some());
        assert_eq!(state.blocks[0].origin, "local_production");

        for index in 1..=BLOCK_LIMIT {
            let view = DagBlockView {
                hash: [u8::try_from(index + 2).unwrap(); 32],
                level: 9 + u64::try_from(index).unwrap(),
                ..DagBlockView::default()
            };
            dashboard.observations.dag(&view, false, false);
        }
        state.drain();
        assert_eq!(state.blocks.len(), BLOCK_LIMIT);
        assert_eq!(state.dag_omitted, 1);
        assert_eq!(state.blocks[0].level, 10);
    }
}
