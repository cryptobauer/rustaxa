//! Converts native observations and delivers them to bounded session queues.

use std::sync::{Arc, Mutex, Weak};

use anyhow::{anyhow, ensure, Result};
use rustaxa_execution::ProductionQueryClient;
use rustaxa_types::PillarBlockData;
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};

use super::subscriptions::{Options, Subscriptions, Topic};
use crate::rpc::block::{decode_header, format_header};
use crate::rpc::filters::{FinalizedLogs, LogFilter};
use crate::rpc::taraxa::{dag_block_json, pbft_schedule_block_json, pillar_block_json};

const QUEUE_CAPACITY: usize = 64;

/// Routes accepted transaction, verified DAG, and finalized block observations to
/// WebSocket clients. Each client holds up to 64 queued notifications. A client
/// that falls behind is disconnected so it cannot miss events silently.
#[derive(Default)]
pub struct Events {
    sessions: Mutex<Vec<Weak<Mutex<SessionState>>>>,
}

pub(super) struct Session<'a> {
    events: &'a Events,
    state: Arc<Mutex<SessionState>>,
    pub notifications: mpsc::Receiver<Delivery>,
    pub lagged: oneshot::Receiver<()>,
}

pub(super) struct Delivery {
    pub id: u32,
    pub result: Arc<Value>,
}

struct SessionState {
    subscriptions: Subscriptions,
    notifications: mpsc::Sender<Delivery>,
    lagged: Option<oneshot::Sender<()>>,
}

pub(super) struct Observation {
    topic: Topic,
    payload: Payload,
}

enum Payload {
    Basic(Arc<Value>),
    OptionalDetails { basic: Arc<Value>, full: Arc<Value> },
    Logs(FinalizedLogs),
}

impl Events {
    /// Publishes a transaction hash when the native pool accepts the transaction.
    pub fn observe_pending_transaction(&self, hash: [u8; 32]) {
        self.publish([Observation::basic(
            Topic::PendingTransactions,
            hash_json(hash),
        )]);
    }

    /// Publishes a verified DAG block directly from its admitted bytes.
    /// Invalid bytes or a mismatched supplied identity return an error.
    pub fn observe_dag_block(&self, bytes: &[u8], expected: Option<[u8; 32]>) -> Result<()> {
        if self.has_subscribers(&[Topic::DagBlocks]) {
            let view = rustaxa_consensus::DagBlockView::from_observed_rlp(bytes)?;
            ensure!(
                expected.is_none_or(|hash| hash == view.hash),
                "OBSERVED_DAG_BLOCK_HASH_MISMATCH"
            );
            let mut full = dag_block_json(&view);
            full.as_object_mut().unwrap().remove("period");
            self.publish([Observation::with_details(
                Topic::DagBlocks,
                hash_json(view.hash),
                full,
            )]);
        }
        Ok(())
    }

    /// Publishes a finalized pillar block with optional signatures.
    pub fn observe_pillar_block(&self, data: PillarBlockData) {
        if self.has_subscribers(&[Topic::PillarBlocks]) {
            let full = pillar_block_json(data, true);
            let basic = json!({ "pillar_block": &full["pillar_block"] });
            self.publish([Observation::with_details(Topic::PillarBlocks, basic, full)]);
        }
    }

    /// Delivers one observed finalization in the legacy order of heads, matching
    /// logs, the finalized DAG pivot if present, and the PBFT schedule if present.
    /// A failed native read or inconsistent block returns an error before delivery.
    pub fn observe_finalized_block(
        &self,
        query: &ProductionQueryClient,
        period: u64,
        hash: [u8; 32],
    ) -> Result<()> {
        let heads = self.has_subscribers(&[Topic::Heads]);
        let logs = self.has_subscribers(&[Topic::Logs]);
        let schedule = self.has_subscribers(&[Topic::FinalizedDagBlocks, Topic::PbftBlocks]);
        if !heads && !logs && !schedule {
            return Ok(());
        }

        let mut observed = Vec::with_capacity(4);
        if heads || logs {
            let receipts = query.transaction_receipts_by_block_number(period)?;
            if heads {
                let view = query.final_chain_block_by_number(period)?;
                let header = decode_header(&view)
                    .map_err(|error| anyhow!("OBSERVED_FINAL_CHAIN_HEADER: {error:?}"))?
                    .ok_or_else(|| anyhow!("OBSERVED_FINAL_CHAIN_HEADER_MISSING"))?;
                ensure!(
                    header.number.as_u64() == period && header.hash.0 == hash,
                    "OBSERVED_FINAL_CHAIN_HEADER_MISMATCH"
                );
                let mut head = format_header(&header);
                head["transactions"] = receipts
                    .iter()
                    .map(|receipt| hash_json(receipt.transaction_hash))
                    .collect();
                observed.push(Observation::basic(Topic::Heads, head));
            }
            if logs {
                let logs = FinalizedLogs::decode(receipts, period, Some(hash))?;
                observed.push(Observation::logs(logs));
            }
        }
        if schedule {
            let view = query.pbft_schedule_block_by_period(period)?;
            if view.found {
                let pivot = view.dag_block_hash_as_pivot;
                if !pivot.is_zero() {
                    observed.push(Observation::basic(
                        Topic::FinalizedDagBlocks,
                        json!({"block": pivot, "period": format!("0x{period:x}")}),
                    ));
                }
                observed.push(Observation::with_details(
                    Topic::PbftBlocks,
                    json!(view.block_hash),
                    pbft_schedule_block_json(view),
                ));
            }
        }
        self.publish(observed);
        Ok(())
    }

    pub(super) fn attach(&self) -> Session<'_> {
        let (sender, notifications) = mpsc::channel(QUEUE_CAPACITY);
        let (cancel, lagged) = oneshot::channel();
        let state = Arc::new(Mutex::new(SessionState {
            subscriptions: Subscriptions::default(),
            notifications: sender,
            lagged: Some(cancel),
        }));
        self.sessions.lock().unwrap().push(Arc::downgrade(&state));
        Session {
            events: self,
            state,
            notifications,
            lagged,
        }
    }

    pub(super) fn has_subscribers(&self, topics: &[Topic]) -> bool {
        self.sessions.lock().unwrap().iter().any(|session| {
            session.upgrade().is_some_and(|session| {
                session
                    .lock()
                    .unwrap()
                    .subscriptions
                    .active
                    .values()
                    .any(|entry| topics.contains(&entry.topic))
            })
        })
    }

    pub(super) fn publish(&self, observations: impl AsRef<[Observation]>) {
        self.sessions.lock().unwrap().retain(|weak| {
            let Some(session) = weak.upgrade() else {
                return false;
            };
            let mut state = session.lock().unwrap();
            let delivered = observations
                .as_ref()
                .iter()
                .all(|event| state.enqueue(event));
            if !delivered {
                if let Some(cancel) = state.lagged.take() {
                    let _ = cancel.send(());
                }
            }
            delivered
        });
    }
}

impl Session<'_> {
    pub fn handle(&self, request: &Value) -> Option<String> {
        self.state.lock().unwrap().subscriptions.handle(request)
    }

    pub fn is_subscribed(&self, id: u32) -> bool {
        self.state
            .lock()
            .unwrap()
            .subscriptions
            .active
            .contains_key(&id)
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        let ptr = Arc::as_ptr(&self.state);
        self.events
            .sessions
            .lock()
            .unwrap()
            .retain(|session| session.as_ptr() != ptr);
    }
}

impl SessionState {
    fn enqueue(&self, event: &Observation) -> bool {
        self.subscriptions.active.iter().all(|(&id, entry)| {
            if event.topic != entry.topic {
                return true;
            }
            match (&event.payload, &entry.options) {
                (Payload::Logs(logs), Options::Logs(filter)) => self.enqueue_logs(id, logs, filter),
                (Payload::Basic(result), _)
                | (Payload::OptionalDetails { basic: result, .. }, Options::Basic)
                | (Payload::OptionalDetails { full: result, .. }, Options::Full) => {
                    self.send(id, Arc::clone(result))
                }
                _ => unreachable!("log options and observations share a topic"),
            }
        })
    }

    fn enqueue_logs(&self, id: u32, logs: &FinalizedLogs, filter: &LogFilter) -> bool {
        logs.matching_rows(filter)
            .all(|result| self.send(id, Arc::new(result)))
    }

    fn send(&self, id: u32, result: Arc<Value>) -> bool {
        self.notifications.try_send(Delivery { id, result }).is_ok()
    }
}

impl Observation {
    pub(super) fn basic(topic: Topic, value: Value) -> Self {
        Self {
            topic,
            payload: Payload::Basic(Arc::new(value)),
        }
    }

    pub(super) fn with_details(topic: Topic, basic: Value, full: Value) -> Self {
        Self {
            topic,
            payload: Payload::OptionalDetails {
                basic: Arc::new(basic),
                full: Arc::new(full),
            },
        }
    }

    pub(super) fn logs(logs: FinalizedLogs) -> Self {
        Self {
            topic: Topic::Logs,
            payload: Payload::Logs(logs),
        }
    }
}

fn hash_json(hash: [u8; 32]) -> Value {
    Value::String(format!("0x{}", hex::encode(hash)))
}
