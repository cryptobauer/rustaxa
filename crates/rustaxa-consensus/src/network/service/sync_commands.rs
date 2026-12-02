//! Applies native sync lifecycle commands and rejects out-of-generation reports.

use super::*;

impl ConsensusNetworkApi {
    pub(super) fn apply_pbft_sync_command(
        &mut self,
        request: NetworkPbftSyncCommandRequest,
    ) -> Result<NetworkPbftSyncCommandOutcome> {
        let api = self;
        let mut outcome = match request.kind {
            0 => {
                let outcome = api.admit_pbft_sync_source(NetworkPbftSyncSourceRequest {
                    peer_id: request.peer_id,
                    source: request.source,
                });
                Ok(NetworkPbftSyncCommandOutcome {
                    accepted: outcome.accepted,
                    active: outcome.active,
                    stopped: false,
                    expired: false,
                    restart_sync: false,
                    retry: false,
                    request_next: false,
                    request_pending_dag_if_idle: false,
                    deep_syncing: false,
                    generation: outcome.generation,
                    error_code: outcome.error_code,
                })
            }
            1 => {
                let outcome = api.record_pbft_sync_activity(NetworkPbftSyncActivityRequest {
                    now_ms: request.now_ms,
                    generation: request.generation,
                    peer_id: request.peer_id,
                });
                Ok(NetworkPbftSyncCommandOutcome {
                    accepted: outcome.accepted,
                    active: outcome.accepted,
                    stopped: false,
                    expired: false,
                    restart_sync: false,
                    retry: false,
                    request_next: false,
                    request_pending_dag_if_idle: false,
                    deep_syncing: outcome.deep_syncing,
                    generation: outcome.generation,
                    error_code: outcome.error_code,
                })
            }
            2 => {
                let outcome = api.stop_pbft_sync(NetworkPbftSyncStopRequest {
                    generation: request.generation,
                    peer_id: request.peer_id,
                    reason: request.reason,
                });
                Ok(NetworkPbftSyncCommandOutcome {
                    accepted: outcome.stopped,
                    active: false,
                    stopped: outcome.stopped,
                    expired: false,
                    restart_sync: false,
                    retry: false,
                    request_next: false,
                    request_pending_dag_if_idle: false,
                    deep_syncing: false,
                    generation: outcome.generation,
                    error_code: outcome.error_code,
                })
            }
            3 => {
                let outcome = api.handle_pbft_sync_disconnect(NetworkPbftSyncDisconnectRequest {
                    generation: request.generation,
                    peer_id: request.peer_id,
                    peer_session_id: request.peer_session_id,
                });
                Ok(NetworkPbftSyncCommandOutcome {
                    accepted: outcome.stopped,
                    active: false,
                    stopped: outcome.stopped,
                    expired: false,
                    restart_sync: outcome.restart_sync,
                    retry: false,
                    request_next: false,
                    request_pending_dag_if_idle: false,
                    deep_syncing: false,
                    generation: outcome.generation,
                    error_code: outcome.error_code,
                })
            }
            4 => {
                let outcome = api.tick_pbft_sync(NetworkPbftSyncTickRequest {
                    now_ms: request.now_ms,
                    generation: request.generation,
                });
                Ok(NetworkPbftSyncCommandOutcome {
                    accepted: outcome.expired,
                    active: !outcome.expired,
                    stopped: outcome.expired,
                    expired: outcome.expired,
                    restart_sync: outcome.restart_sync,
                    retry: false,
                    request_next: false,
                    request_pending_dag_if_idle: false,
                    deep_syncing: false,
                    generation: outcome.generation,
                    error_code: outcome.error_code,
                })
            }
            5 => {
                if !api.pbft_sync.active
                    || api.pbft_sync.generation != request.generation
                    || api.pbft_sync.peer_id != request.peer_id
                {
                    Ok(NetworkPbftSyncCommandOutcome {
                        accepted: false,
                        active: api.pbft_sync.active,
                        stopped: false,
                        expired: false,
                        restart_sync: false,
                        retry: false,
                        request_next: false,
                        request_pending_dag_if_idle: false,
                        deep_syncing: api.pbft_sync.deep_syncing,
                        generation: api.pbft_sync.generation,
                        error_code: "NETWORK_PBFT_SYNC_STALE_COMPLETION".to_owned(),
                    })
                } else if request.sync_queue_size != 0 {
                    Ok(NetworkPbftSyncCommandOutcome {
                        accepted: true,
                        active: true,
                        stopped: false,
                        expired: false,
                        restart_sync: false,
                        retry: true,
                        request_next: false,
                        request_pending_dag_if_idle: false,
                        deep_syncing: api.pbft_sync.deep_syncing,
                        generation: api.pbft_sync.generation,
                        error_code: ERROR_NONE.to_owned(),
                    })
                } else {
                    let stopped = api.stop_pbft_sync(NetworkPbftSyncStopRequest {
                        generation: request.generation,
                        peer_id: request.peer_id,
                        reason: NETWORK_PBFT_SYNC_STOP_REASON_COMPLETED,
                    });
                    Ok(NetworkPbftSyncCommandOutcome {
                        accepted: stopped.stopped,
                        active: false,
                        stopped: stopped.stopped,
                        expired: false,
                        restart_sync: stopped.stopped,
                        retry: false,
                        request_next: false,
                        request_pending_dag_if_idle: stopped.stopped,
                        deep_syncing: false,
                        generation: stopped.generation,
                        error_code: stopped.error_code,
                    })
                }
            }
            6 | 7 => {
                if !api.pbft_sync.active
                    || api.pbft_sync.generation != request.generation
                    || api.pbft_sync.peer_id != request.peer_id
                {
                    Ok(NetworkPbftSyncCommandOutcome {
                        accepted: false,
                        active: api.pbft_sync.active,
                        stopped: false,
                        expired: false,
                        restart_sync: false,
                        retry: false,
                        request_next: false,
                        request_pending_dag_if_idle: false,
                        deep_syncing: api.pbft_sync.deep_syncing,
                        generation: api.pbft_sync.generation,
                        error_code: "NETWORK_PBFT_SYNC_STALE_CONTINUATION".to_owned(),
                    })
                } else if request.kind == 7
                    && (request.retry_delay_ms == 0
                        || u64::from(request.retry_count)
                            > NETWORK_PBFT_SYNC_INACTIVITY_THRESHOLD_MS / request.retry_delay_ms)
                {
                    let stopped = api.stop_pbft_sync(NetworkPbftSyncStopRequest {
                        generation: request.generation,
                        peer_id: request.peer_id,
                        reason: NETWORK_PBFT_SYNC_STOP_REASON_TRANSPORT_FAILED,
                    });
                    Ok(NetworkPbftSyncCommandOutcome {
                        accepted: stopped.stopped,
                        active: false,
                        stopped: stopped.stopped,
                        expired: false,
                        restart_sync: false,
                        retry: false,
                        request_next: false,
                        request_pending_dag_if_idle: false,
                        deep_syncing: false,
                        generation: stopped.generation,
                        error_code: stopped.error_code,
                    })
                } else if request.kind == 6 && request.syncing_period > request.remote_period {
                    let stopped = api.stop_pbft_sync(NetworkPbftSyncStopRequest {
                        generation: request.generation,
                        peer_id: request.peer_id,
                        reason: NETWORK_PBFT_SYNC_STOP_REASON_COMPLETED,
                    });
                    Ok(NetworkPbftSyncCommandOutcome {
                        accepted: stopped.stopped,
                        active: false,
                        stopped: stopped.stopped,
                        expired: false,
                        restart_sync: false,
                        retry: false,
                        request_next: false,
                        request_pending_dag_if_idle: false,
                        deep_syncing: false,
                        generation: stopped.generation,
                        error_code: stopped.error_code,
                    })
                } else {
                    let wait_threshold = request
                        .finalized_period
                        .saturating_add(10_u64.saturating_mul(request.sync_level_size));
                    let retry = request.syncing_period > wait_threshold;
                    Ok(NetworkPbftSyncCommandOutcome {
                        accepted: true,
                        active: true,
                        stopped: false,
                        expired: false,
                        restart_sync: false,
                        retry,
                        request_next: !retry,
                        request_pending_dag_if_idle: false,
                        deep_syncing: api.pbft_sync.deep_syncing,
                        generation: api.pbft_sync.generation,
                        error_code: ERROR_NONE.to_owned(),
                    })
                }
            }
            kind => Err(anyhow!("unknown PBFT-sync lifecycle command kind {kind}")),
        }?;
        let snapshot = api.pbft_sync_status(request.now_ms);
        outcome.active = snapshot.active;
        outcome.deep_syncing = snapshot.deep_syncing;
        outcome.generation = snapshot.generation;
        Ok(outcome)
    }
}
