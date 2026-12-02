//! Maintains PBFT sync peer identity, inactivity, retries and stop conditions.

use super::*;

#[derive(Clone, Debug)]
pub(super) struct NetworkPbftSyncLifecycle {
    pub(super) active: bool,
    pub(super) deep_syncing: bool,
    pub(super) generation: u64,
    pub(super) peer_id: [u8; 64],
    pub(super) last_peer_id: [u8; 64],
    pub(super) has_last_peer: bool,
    pub(super) target_chain_size: u64,
    pub(super) current_period: u64,
    pub(super) request_period: u64,
    pub(super) started_at_ms: u64,
    pub(super) last_activity_ms: u64,
    pub(super) deep_syncing_threshold: u64,
    inactivity_threshold_ms: u64,
    pub(super) start_count: u64,
    pub(super) stop_count: u64,
    pub(super) inactivity_count: u64,
    pub(super) disconnect_count: u64,
    pub(super) last_stop_reason: u8,
    pub(super) peer_last_status_chain_size: HashMap<[u8; 64], (u64, u64)>,
}

impl NetworkPbftSyncLifecycle {
    pub(super) fn new(deep_syncing_threshold: u64) -> Self {
        Self {
            active: false,
            deep_syncing: false,
            generation: 0,
            peer_id: [0; 64],
            last_peer_id: [0; 64],
            has_last_peer: false,
            target_chain_size: 0,
            current_period: 0,
            request_period: 0,
            started_at_ms: 0,
            last_activity_ms: 0,
            deep_syncing_threshold,
            inactivity_threshold_ms: NETWORK_PBFT_SYNC_INACTIVITY_THRESHOLD_MS,
            start_count: 0,
            stop_count: 0,
            inactivity_count: 0,
            disconnect_count: 0,
            last_stop_reason: NETWORK_PBFT_SYNC_STOP_REASON_NONE,
            peer_last_status_chain_size: HashMap::new(),
        }
    }

    fn refresh_deep_syncing(&mut self) {
        self.deep_syncing = self.active
            && self.target_chain_size.saturating_sub(self.current_period)
                >= self.deep_syncing_threshold;
    }

    fn stop(&mut self, reason: u8) {
        self.active = false;
        self.deep_syncing = false;
        self.peer_id = [0; 64];
        self.stop_count = self.stop_count.saturating_add(1);
        self.last_stop_reason = reason;
        if reason == NETWORK_PBFT_SYNC_STOP_REASON_INACTIVE {
            self.inactivity_count = self.inactivity_count.saturating_add(1);
        }
        if reason == NETWORK_PBFT_SYNC_STOP_REASON_DISCONNECTED {
            self.disconnect_count = self.disconnect_count.saturating_add(1);
        }
    }

    pub(super) fn snapshot(&self, now_ms: u64) -> NetworkPbftSyncSnapshot {
        NetworkPbftSyncSnapshot {
            active: self.active,
            deep_syncing: self.deep_syncing,
            generation: self.generation,
            has_peer: self.active,
            peer_id: self.peer_id,
            has_last_peer: self.has_last_peer,
            last_peer_id: self.last_peer_id,
            target_chain_size: self.target_chain_size,
            current_period: self.current_period,
            request_period: self.request_period,
            started_at_ms: self.started_at_ms,
            last_activity_ms: self.last_activity_ms,
            elapsed_ms: if self.active {
                now_ms.saturating_sub(self.started_at_ms)
            } else {
                0
            },
            inactive_for_ms: if self.active {
                now_ms.saturating_sub(self.last_activity_ms)
            } else {
                0
            },
            start_count: self.start_count,
            stop_count: self.stop_count,
            inactivity_count: self.inactivity_count,
            disconnect_count: self.disconnect_count,
            last_stop_reason: self.last_stop_reason,
        }
    }
}

impl ConsensusNetworkService {
    /// Atomically selects a serviceable peer and starts one native sync generation.
    pub fn begin_pbft_sync(
        &self,
        request: NetworkPbftSyncStartRequest,
    ) -> Result<NetworkPbftSyncStartOutcome> {
        Ok(self.lock_api()?.begin_pbft_sync(request))
    }

    /// Correlates one response peer with the active or most-recent sync generation.
    pub fn admit_pbft_sync_source(
        &self,
        request: NetworkPbftSyncSourceRequest,
    ) -> Result<NetworkPbftSyncSourceOutcome> {
        Ok(self.lock_api()?.admit_pbft_sync_source(request))
    }

    /// Records progress for an exact native PBFT-sync generation.
    pub fn record_pbft_sync_activity(
        &self,
        request: NetworkPbftSyncActivityRequest,
    ) -> Result<NetworkPbftSyncActivityOutcome> {
        Ok(self.lock_api()?.record_pbft_sync_activity(request))
    }

    /// Stops an exact native PBFT-sync generation.
    pub fn stop_pbft_sync(
        &self,
        request: NetworkPbftSyncStopRequest,
    ) -> Result<NetworkPbftSyncStopOutcome> {
        Ok(self.lock_api()?.stop_pbft_sync(request))
    }

    /// Applies selected-peer disconnect recovery to an exact sync generation.
    pub fn handle_pbft_sync_disconnect(
        &self,
        request: NetworkPbftSyncDisconnectRequest,
    ) -> Result<NetworkPbftSyncDisconnectOutcome> {
        Ok(self.lock_api()?.handle_pbft_sync_disconnect(request))
    }

    /// Applies the inactivity policy for an exact timer-observed generation.
    pub fn tick_pbft_sync(
        &self,
        request: NetworkPbftSyncTickRequest,
    ) -> Result<NetworkPbftSyncTickOutcome> {
        Ok(self.lock_api()?.tick_pbft_sync(request))
    }

    /// Applies one generation-correlated lifecycle command under the service lock.
    pub fn apply_pbft_sync_command(
        &self,
        request: NetworkPbftSyncCommandRequest,
    ) -> Result<NetworkPbftSyncCommandOutcome> {
        self.lock_api()?.apply_pbft_sync_command(request)
    }

    /// Updates native PBFT sync progress and recomputes deep-sync state.
    pub fn update_pbft_sync_period(&self, current_period: u64) -> Result<NetworkPbftSyncSnapshot> {
        Ok(self.lock_api()?.update_pbft_sync_period(current_period))
    }

    /// Returns a side-effect-free snapshot for query, statistics, and egress readers.
    pub fn pbft_sync_status(&self, now_ms: u64) -> Result<NetworkPbftSyncSnapshot> {
        Ok(self.lock_api()?.pbft_sync_status(now_ms))
    }
}

impl ConsensusNetworkApi {
    /// Atomically selects a serviceable peer and opens a new sync generation.
    #[must_use]
    pub fn begin_pbft_sync(
        &mut self,
        request: NetworkPbftSyncStartRequest,
    ) -> NetworkPbftSyncStartOutcome {
        if !request.start {
            let plan = plan_max_chain_peer_selection(NetworkPeerSelectionFacts {
                local_pbft_syncing_period: request.local_pbft_synced_period,
                candidates: request.candidates,
            });
            return NetworkPbftSyncStartOutcome {
                status: plan.status,
                error_code: plan.error_code,
                started: false,
                has_peer: plan.has_peer,
                peer_id: plan.peer_id,
                peer_pbft_chain_size: plan.peer_pbft_chain_size,
                request_period: request.local_pbft_synced_period.saturating_add(1),
                generation: self.pbft_sync.generation,
                deep_syncing: self.pbft_sync.deep_syncing,
                enable_snapshot_creation: false,
            };
        }
        let plan = plan_pbft_sync_start(NetworkPbftSyncStartFacts {
            local_pbft_syncing: self.pbft_sync.active,
            local_pbft_synced_period: request.local_pbft_synced_period,
            local_pbft_chain_size: request.local_pbft_chain_size,
            candidates: request.candidates,
        });
        if !plan.start_sync {
            return NetworkPbftSyncStartOutcome {
                status: plan.status,
                error_code: plan.error_code,
                started: false,
                has_peer: plan.has_peer,
                peer_id: plan.peer_id,
                peer_pbft_chain_size: plan.peer_pbft_chain_size,
                request_period: plan.request_period,
                generation: self.pbft_sync.generation,
                deep_syncing: self.pbft_sync.deep_syncing,
                enable_snapshot_creation: plan.enable_snapshot_creation,
            };
        }

        let Some(generation) = self.pbft_sync.generation.checked_add(1) else {
            return NetworkPbftSyncStartOutcome {
                status: NETWORK_STATUS_PLAN_STATUS_ALREADY_SYNCING,
                error_code: "NETWORK_PBFT_SYNC_GENERATION_EXHAUSTED".to_owned(),
                started: false,
                has_peer: plan.has_peer,
                peer_id: plan.peer_id,
                peer_pbft_chain_size: plan.peer_pbft_chain_size,
                request_period: plan.request_period,
                generation: self.pbft_sync.generation,
                deep_syncing: false,
                enable_snapshot_creation: false,
            };
        };
        self.pbft_sync.active = true;
        self.pbft_sync.generation = generation;
        self.pbft_sync.peer_id = plan.peer_id;
        self.pbft_sync.last_peer_id = plan.peer_id;
        self.pbft_sync.has_last_peer = true;
        self.pbft_sync.target_chain_size = plan.peer_pbft_chain_size;
        self.pbft_sync.current_period = request.local_pbft_synced_period;
        self.pbft_sync.request_period = plan.request_period;
        self.pbft_sync.started_at_ms = request.now_ms;
        self.pbft_sync.last_activity_ms = request.now_ms;
        self.pbft_sync.start_count = self.pbft_sync.start_count.saturating_add(1);
        self.pbft_sync.last_stop_reason = NETWORK_PBFT_SYNC_STOP_REASON_NONE;
        self.pbft_sync.refresh_deep_syncing();

        NetworkPbftSyncStartOutcome {
            status: plan.status,
            error_code: plan.error_code,
            started: true,
            has_peer: true,
            peer_id: plan.peer_id,
            peer_pbft_chain_size: plan.peer_pbft_chain_size,
            request_period: plan.request_period,
            generation,
            deep_syncing: self.pbft_sync.deep_syncing,
            enable_snapshot_creation: false,
        }
    }

    /// Correlates one response source against native current/last peer identity.
    #[must_use]
    pub fn admit_pbft_sync_source(
        &self,
        request: NetworkPbftSyncSourceRequest,
    ) -> NetworkPbftSyncSourceOutcome {
        let accepted = match request.source {
            NETWORK_PBFT_SYNC_SOURCE_ACTIVE => {
                self.pbft_sync.active && request.peer_id == self.pbft_sync.peer_id
            }
            NETWORK_PBFT_SYNC_SOURCE_LAST => {
                self.pbft_sync.has_last_peer && request.peer_id == self.pbft_sync.last_peer_id
            }
            _ => false,
        };
        let error_code = if accepted {
            ERROR_NONE
        } else if request.source != NETWORK_PBFT_SYNC_SOURCE_ACTIVE
            && request.source != NETWORK_PBFT_SYNC_SOURCE_LAST
        {
            "NETWORK_PBFT_SYNC_SOURCE_KIND_INVALID"
        } else if request.source == NETWORK_PBFT_SYNC_SOURCE_ACTIVE && !self.pbft_sync.active {
            "NETWORK_PBFT_SYNC_NOT_ACTIVE"
        } else {
            "NETWORK_PBFT_SYNC_SOURCE_MISMATCH"
        };
        NetworkPbftSyncSourceOutcome {
            accepted,
            generation: self.pbft_sync.generation,
            active: self.pbft_sync.active,
            error_code: error_code.to_owned(),
        }
    }

    /// Records activity only when generation and response source still match.
    #[must_use]
    pub fn record_pbft_sync_activity(
        &mut self,
        request: NetworkPbftSyncActivityRequest,
    ) -> NetworkPbftSyncActivityOutcome {
        let accepted = self.pbft_sync.active
            && request.generation == self.pbft_sync.generation
            && request.peer_id == self.pbft_sync.peer_id;
        if accepted {
            self.pbft_sync.last_activity_ms = self.pbft_sync.last_activity_ms.max(request.now_ms);
        }
        NetworkPbftSyncActivityOutcome {
            accepted,
            generation: self.pbft_sync.generation,
            deep_syncing: self.pbft_sync.deep_syncing,
            error_code: if accepted {
                ERROR_NONE.to_owned()
            } else {
                "NETWORK_PBFT_SYNC_STALE_ACTIVITY".to_owned()
            },
        }
    }

    /// Stops a session only when its generation and selected peer still match.
    #[must_use]
    pub fn stop_pbft_sync(
        &mut self,
        request: NetworkPbftSyncStopRequest,
    ) -> NetworkPbftSyncStopOutcome {
        let valid_reason = matches!(
            request.reason,
            NETWORK_PBFT_SYNC_STOP_REASON_COMPLETED
                | NETWORK_PBFT_SYNC_STOP_REASON_INACTIVE
                | NETWORK_PBFT_SYNC_STOP_REASON_DISCONNECTED
                | NETWORK_PBFT_SYNC_STOP_REASON_TRANSPORT_FAILED
                | NETWORK_PBFT_SYNC_STOP_REASON_REPLACED
        );
        let stopped = valid_reason
            && self.pbft_sync.active
            && request.generation == self.pbft_sync.generation
            && request.peer_id == self.pbft_sync.peer_id;
        if stopped {
            self.pbft_sync.stop(request.reason);
        }
        NetworkPbftSyncStopOutcome {
            stopped,
            generation: self.pbft_sync.generation,
            error_code: if stopped {
                ERROR_NONE.to_owned()
            } else if !valid_reason {
                "NETWORK_PBFT_SYNC_STOP_REASON_INVALID".to_owned()
            } else {
                "NETWORK_PBFT_SYNC_STALE_STOP".to_owned()
            },
        }
    }

    /// Stops the selected session and requests recovery after a matching disconnect.
    #[must_use]
    pub fn handle_pbft_sync_disconnect(
        &mut self,
        request: NetworkPbftSyncDisconnectRequest,
    ) -> NetworkPbftSyncDisconnectOutcome {
        let current_generation = request.generation == self.pbft_sync.generation;
        if self
            .pbft_sync
            .peer_last_status_chain_size
            .get(&request.peer_id)
            .is_some_and(|(session, _)| *session == request.peer_session_id)
        {
            self.pbft_sync
                .peer_last_status_chain_size
                .remove(&request.peer_id);
        }
        let stopped = self.pbft_sync.active
            && current_generation
            && request.peer_id == self.pbft_sync.peer_id;
        if stopped {
            self.pbft_sync
                .stop(NETWORK_PBFT_SYNC_STOP_REASON_DISCONNECTED);
        }
        NetworkPbftSyncDisconnectOutcome {
            stopped,
            restart_sync: stopped,
            generation: self.pbft_sync.generation,
            error_code: if stopped {
                ERROR_NONE.to_owned()
            } else {
                "NETWORK_PBFT_SYNC_STALE_DISCONNECT".to_owned()
            },
        }
    }

    /// Applies the fixed inactivity policy to the generation observed by a timer.
    #[must_use]
    pub fn tick_pbft_sync(
        &mut self,
        request: NetworkPbftSyncTickRequest,
    ) -> NetworkPbftSyncTickOutcome {
        let current_generation = request.generation == self.pbft_sync.generation;
        let expired = self.pbft_sync.active
            && current_generation
            && request
                .now_ms
                .saturating_sub(self.pbft_sync.last_activity_ms)
                > self.pbft_sync.inactivity_threshold_ms;
        if expired {
            self.pbft_sync.stop(NETWORK_PBFT_SYNC_STOP_REASON_INACTIVE);
        }
        NetworkPbftSyncTickOutcome {
            expired,
            restart_sync: expired,
            generation: self.pbft_sync.generation,
            error_code: if expired || (current_generation && self.pbft_sync.active) {
                ERROR_NONE.to_owned()
            } else if !current_generation {
                "NETWORK_PBFT_SYNC_STALE_TICK".to_owned()
            } else {
                "NETWORK_PBFT_SYNC_NOT_ACTIVE".to_owned()
            },
        }
    }

    /// Updates the current period and recomputes deep sync with saturating subtraction.
    #[must_use]
    pub fn update_pbft_sync_period(&mut self, current_period: u64) -> NetworkPbftSyncSnapshot {
        self.pbft_sync.current_period = current_period;
        self.pbft_sync.refresh_deep_syncing();
        self.pbft_sync.snapshot(self.pbft_sync.last_activity_ms)
    }

    /// Returns a read-only sync snapshot without applying inactivity policy.
    #[must_use]
    pub fn pbft_sync_status(&self, now_ms: u64) -> NetworkPbftSyncSnapshot {
        self.pbft_sync.snapshot(now_ms)
    }
}
