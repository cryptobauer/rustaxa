//! Ethereum polling filters backed by native pending and finalization observations.

mod criteria;
mod logs;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustaxa_execution::ProductionQueryClient;
use serde_json::Value;

use super::account::parameters::number;
use super::{Dispatcher, Error, ParameterType};
pub(crate) use criteria::LogFilter;
pub(crate) use logs::FinalizedLogs;

const IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// The polling filters shared by a node's RPC listeners and event sources.
///
/// Each filter has its own queue. Polling drains that queue and renews its
/// lifetime. A five-minute sweep discards idle filters.
#[derive(Default)]
pub struct FilterState {
    state: Mutex<Registry>,
}

struct Registry {
    sequences: [u64; 3],
    watches: HashMap<u64, Watch>,
    last_sweep: Instant,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            sequences: [0; 3],
            watches: HashMap::new(),
            last_sweep: Instant::now(),
        }
    }
}

impl Registry {
    fn sweep_idle(&mut self, now: Instant) {
        let elapsed = now.duration_since(self.last_sweep);
        if elapsed >= IDLE_TIMEOUT {
            let remainder = Duration::new(
                elapsed.as_secs() % IDLE_TIMEOUT.as_secs(),
                elapsed.subsec_nanos(),
            );
            self.last_sweep = now - remainder;
            self.watches.retain(|_, watch| {
                self.last_sweep.saturating_duration_since(watch.last_poll) < IDLE_TIMEOUT
            });
        }
    }
}

struct Watch {
    filter: Filter,
    last_poll: Instant,
}

enum Filter {
    Blocks(Vec<[u8; 32]>),
    Pending(Vec<[u8; 32]>),
    Logs {
        criteria: Arc<LogFilter>,
        updates: Vec<Value>,
    },
}

impl Filter {
    fn kind(&self) -> usize {
        match self {
            Self::Blocks(_) => 0,
            Self::Pending(_) => 1,
            Self::Logs { .. } => 2,
        }
    }

    fn take_updates(&mut self) -> Vec<Value> {
        match self {
            Self::Blocks(updates) | Self::Pending(updates) => {
                std::mem::take(updates).iter().map(hash_json).collect()
            }
            Self::Logs { updates, .. } => std::mem::take(updates),
        }
    }
}

impl FilterState {
    /// Queues a hash from the native accepted-pending transaction observation.
    /// Each pending filter receives the hash once per observation.
    pub fn observe_pending_transaction(&self, hash: [u8; 32]) {
        self.with_watches(|state, _| {
            for watch in state.watches.values_mut() {
                if let Filter::Pending(updates) = &mut watch.filter {
                    updates.push(hash);
                }
            }
        });
    }

    /// Queues the observed finalized block hash and reads its logs if needed.
    /// Call in finalization order. Returns an owner or decode error if the log read fails.
    pub fn observe_finalized_block(
        &self,
        query: &ProductionQueryClient,
        period: u64,
        hash: [u8; 32],
    ) -> anyhow::Result<()> {
        self.observe_finalized(period, hash, || FinalizedLogs::read(query, period, hash))
    }

    fn observe_finalized(
        &self,
        period: u64,
        hash: [u8; 32],
        read_logs: impl FnOnce() -> anyhow::Result<FinalizedLogs>,
    ) -> anyhow::Result<()> {
        let (blocks, filters) = self.with_watches(|state, _| {
            let mut blocks = Vec::new();
            let mut filters = Vec::new();
            for (&id, watch) in &state.watches {
                match &watch.filter {
                    Filter::Blocks(_) => blocks.push(id),
                    Filter::Logs { criteria, .. } if criteria.contains_period(period) => {
                        filters.push((id, Arc::clone(criteria)));
                    }
                    _ => {}
                }
            }
            (blocks, filters)
        });
        let updates = if filters.is_empty() {
            Vec::new()
        } else {
            let logs = read_logs()?;
            filters
                .into_iter()
                .map(|(id, filter)| (id, logs.matching(&filter)))
                .collect()
        };
        self.with_watches(|state, _| {
            for id in blocks {
                if let Some(Watch {
                    filter: Filter::Blocks(updates),
                    ..
                }) = state.watches.get_mut(&id)
                {
                    updates.push(hash);
                }
            }
            for (id, logs) in updates {
                if let Some(Watch {
                    filter: Filter::Logs { updates, .. },
                    ..
                }) = state.watches.get_mut(&id)
                {
                    updates.extend(logs);
                }
            }
        });
        Ok(())
    }

    fn with_watches<T>(&self, action: impl FnOnce(&mut Registry, Instant) -> T) -> T {
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        state.sweep_idle(now);
        action(&mut state, now)
    }

    fn install(&self, filter: Filter) -> Value {
        self.with_watches(|state, now| {
            let kind = filter.kind();
            state.sequences[kind] += 1;
            let id = (state.sequences[kind] << 2) | kind as u64;
            state.watches.insert(
                id,
                Watch {
                    filter,
                    last_poll: now,
                },
            );
            Value::String(format!("0x{id:x}"))
        })
    }

    fn uninstall(&self, id: u64) -> Value {
        self.with_watches(|state, _| Value::Bool(state.watches.remove(&id).is_some()))
    }

    fn poll(&self, id: u64) -> Value {
        self.with_watches(|state, now| {
            let updates = state
                .watches
                .get_mut(&id)
                .map(|watch| {
                    watch.last_poll = now;
                    watch.filter.take_updates()
                })
                .unwrap_or_default();
            Value::Array(updates)
        })
    }

    fn log_filter(&self, id: u64) -> Option<Arc<LogFilter>> {
        self.with_watches(|state, _| match &state.watches.get(&id)?.filter {
            Filter::Logs { criteria, .. } => Some(Arc::clone(criteria)),
            _ => None,
        })
    }
}

impl Dispatcher {
    /// Registers the legacy Ethereum polling filter and log replay methods.
    /// Log replay uses finalized state. An unknown filter returns an empty
    /// array for polling and replay, or false for uninstall.
    pub fn register_eth_filters(
        &mut self,
        query: ProductionQueryClient,
        filters: Arc<FilterState>,
    ) {
        let filter_query = query.clone();
        let log_filters = Arc::clone(&filters);
        self.register_method("eth_newFilter", &[ParameterType::Object], move |args| {
            let filter = parse_filter(&filter_query, &args[0])?;
            Ok(log_filters.install(Filter::Logs {
                criteria: Arc::new(filter),
                updates: Vec::new(),
            }))
        });

        let blocks = Arc::clone(&filters);
        self.register_method("eth_newBlockFilter", &[], move |_| {
            Ok(blocks.install(Filter::Blocks(Vec::new())))
        });

        let pending = Arc::clone(&filters);
        self.register_method("eth_newPendingTransactionFilter", &[], move |_| {
            Ok(pending.install(Filter::Pending(Vec::new())))
        });

        let uninstall = Arc::clone(&filters);
        self.register_method(
            "eth_uninstallFilter",
            &[ParameterType::String],
            move |args| Ok(uninstall.uninstall(filter_id(&args[0])?)),
        );

        let polling = Arc::clone(&filters);
        self.register_method(
            "eth_getFilterChanges",
            &[ParameterType::String],
            move |args| Ok(polling.poll(filter_id(&args[0])?)),
        );

        let replay = query.clone();
        self.register_method("eth_getFilterLogs", &[ParameterType::String], move |args| {
            let Some(filter) = filters.log_filter(filter_id(&args[0])?) else {
                return Ok(Value::Array(Vec::new()));
            };
            logs::replay(&replay, &filter).map_err(owner_error)
        });

        self.register_method("eth_getLogs", &[ParameterType::Object], move |args| {
            let filter = parse_filter(&query, &args[0])?;
            logs::replay(&query, &filter).map_err(owner_error)
        });
    }
}

fn parse_filter(query: &ProductionQueryClient, criteria: &Value) -> Result<LogFilter, Error> {
    LogFilter::polling(criteria, || {
        query.final_chain_last_block_number().map_err(owner_error)
    })
}

fn filter_id(value: &Value) -> Result<u64, Error> {
    number(value.as_str().unwrap())
}

fn hash_json(hash: &[u8; 32]) -> Value {
    Value::String(format!("0x{}", hex::encode(hash)))
}

fn owner_error(error: anyhow::Error) -> Error {
    Error::Internal(error.to_string())
}

#[cfg(test)]
mod tests;
