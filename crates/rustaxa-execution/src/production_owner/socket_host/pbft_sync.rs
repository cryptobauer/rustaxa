//! Correlates native PBFT sync commands and timers with one socket session.

mod ingress;

mod diagnostics;
mod metrics;
mod requests;

use super::*;
use diagnostics::SyncBatch;
pub(super) use diagnostics::SyncLog;
pub use metrics::{SyncBatchOutcome, SyncMetricsSnapshot, SyncRetryReason};
use rustaxa_consensus::{
    network::service::*,
    pbft_service::{PbftSyncIngressAction, PbftSyncIngressSource},
};
use rustaxa_network::telemetry::PacketOutcome;

#[cfg(test)]
mod tests;

const SYNC_RETRY: Duration = Duration::from_millis(10);

pub(super) struct SyncSession {
    peer: PeerRef,
    lane: u32,
    generation: u64,
    retry: Option<PendingRetry>,
    batch: Option<SyncBatch>,
    batch_started_at: Option<Instant>,
}

#[derive(Clone, Copy)]
enum Retry {
    Complete,
    Continue(u32),
}

#[derive(Clone, Copy)]
struct PendingRetry {
    due: Instant,
    retry: Retry,
    remote_period: Option<u64>,
    source_id: Option<u64>,
}

impl Retry {
    fn reason(self) -> SyncRetryReason {
        match self {
            Self::Complete => SyncRetryReason::FinalizationQueueNotEmpty,
            Self::Continue(_) => SyncRetryReason::FinalizationQueueBacklog,
        }
    }
}

impl Worker {
    pub(super) fn observe_sync(
        &mut self,
        finalized_period: Option<u64>,
        sync: Option<&NetworkPbftSyncSnapshot>,
        now: Instant,
    ) -> Option<u64> {
        let sync = sync?;
        let advertised_period = self.sync_session.as_ref().and_then(|session| {
            self.peers
                .get(&session.peer.node)
                .filter(|peer| peer.session == session.peer)
                .map(|peer| peer.chain_size)
        });
        self.sync_log.observe(
            now,
            finalized_period,
            advertised_period,
            sync.active,
            sync.last_stop_reason,
        )
    }

    pub(super) fn sync_peer(&self) -> Option<(PeerRef, u64)> {
        self.sync_session
            .as_ref()
            .map(|session| (session.peer.clone(), session.generation))
    }

    pub(super) fn now_ms(&self) -> u64 {
        u64::try_from(self.clock_start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    pub(super) fn pbft_packet(&mut self, source: &PacketSource, payload: &[u8]) -> Result<()> {
        match source.packet_type {
            PacketType::GetPbftSyncPacket => {
                let decision =
                    self.client
                        .ingest_get_pbft_sync_request(NetworkGetPbftSyncRequest {
                            tarcap_version: source.capability_version,
                            peer_id: source.peer.node.0.0,
                            request_rlp: payload,
                            source_payload_id: source.packet_id,
                        })?;
                self.observe_native_decision(decision.status);
                self.drain_effects(
                    source.capability_version,
                    decision.payload_id,
                    &self.source_targets(&source.peer),
                )?;
            }
            PacketType::PbftSyncPacket => self.receive_sync(source, payload)?,
            PacketType::PbftBlocksBundlePacket => {
                let Some(session) = self
                    .sync_session
                    .as_ref()
                    .filter(|session| session.peer == source.peer)
                else {
                    self.observe_packet_outcome(PacketOutcome::DomainIgnored);
                    return Ok(());
                };
                let command = self.sync_command(0, session)?;
                let allowed =
                    self.client
                        .apply_pbft_sync_command(NetworkPbftSyncCommandRequest {
                            source: NETWORK_PBFT_SYNC_SOURCE_LAST,
                            ..command
                        })?;
                if allowed.accepted {
                    let outcome = {
                        let mut observe = self.packet_observation.pbft_observer(source);
                        self.client.ingest_pbft_blocks_bundle_observed(
                            payload,
                            source.packet_id,
                            observe
                                .as_mut()
                                .map(|observe| observe as &mut dyn FnMut(u64, [u8; 32])),
                        )?
                    };
                    self.observe_native_decision(outcome.status);
                    if outcome.status != NETWORK_INGRESS_STATUS_ACCEPTED {
                        self.malicious_disconnect(&source.peer);
                    }
                } else {
                    self.observe_packet_outcome(PacketOutcome::DomainIgnored);
                }
            }
            _ => unreachable!("PBFT sync packet family"),
        }
        Ok(())
    }

    pub(super) fn start_pbft_sync(&mut self, lane: u32, source_id: Option<u64>) -> Result<bool> {
        if let Some(outcome) = self.begin_sync_session(lane, None)? {
            self.request_sync_period(outcome.request_period, source_id)?;
            return Ok(true);
        }
        Ok(false)
    }

    fn begin_sync_session(
        &mut self,
        lane: u32,
        preferred: Option<&PeerRef>,
    ) -> Result<Option<NetworkPbftSyncStartOutcome>> {
        let local = self.query.consensus_live_status()?;
        let candidates = self
            .peers
            .values()
            .filter(|state| {
                state.lane == lane
                    && state.ready
                    && self.socket.is_live(&state.session)
                    && preferred.is_none_or(|peer| state.session == *peer)
            })
            .map(|state| state.sync_candidate(local.finalized_chain_size))
            .collect();
        let outcome = self.client.begin_pbft_sync(NetworkPbftSyncStartRequest {
            start: true,
            now_ms: self.now_ms(),
            local_pbft_synced_period: local.syncing_period,
            local_pbft_chain_size: local.finalized_chain_size,
            candidates,
        })?;
        if outcome.started {
            self.socket.set_deep_sync(outcome.deep_syncing);
            let state = self
                .peers
                .get_mut(&NodeId::new(outcome.peer_id))
                .context("PBFT sync selected unknown peer")?;
            state.dag.reset_synced(local.finalized_chain_size);
            self.sync_session = Some(SyncSession {
                peer: state.session.clone(),
                lane,
                generation: outcome.generation,
                retry: None,
                batch: None,
                batch_started_at: None,
            });
            self.sync_log.begin(
                Instant::now(),
                local.finalized_chain_size,
                outcome.peer_pbft_chain_size,
            );
            return Ok(Some(outcome));
        }
        Ok(None)
    }

    fn sync_command(
        &self,
        kind: u8,
        session: &SyncSession,
    ) -> Result<NetworkPbftSyncCommandRequest> {
        let (sync_queue_size, syncing_period, finalized_period) = if matches!(kind, 2 | 5..=7) {
            let local = self.query.consensus_live_status()?;
            (
                local.sync_queue_size,
                local.syncing_period,
                local.finalized_chain_size,
            )
        } else {
            (0, 0, 0)
        };
        Ok(NetworkPbftSyncCommandRequest {
            kind,
            now_ms: self.now_ms(),
            generation: session.generation,
            peer_id: session.peer.node.0.0,
            peer_session_id: session.peer.session.0,
            source: NETWORK_PBFT_SYNC_SOURCE_ACTIVE,
            reason: NETWORK_PBFT_SYNC_STOP_REASON_NONE,
            sync_queue_size,
            syncing_period,
            finalized_period,
            remote_period: 0,
            sync_level_size: self.sync_level_size,
            retry_count: 0,
            retry_delay_ms: SYNC_RETRY.as_millis() as u64,
        })
    }

    fn stop_sync(&mut self, reason: u8) -> Result<()> {
        let Some(session) = self.sync_session.as_ref() else {
            return Ok(());
        };
        let command = self.sync_command(2, session)?;
        let finalized_period = command.finalized_period;
        let result = self
            .client
            .apply_pbft_sync_command(NetworkPbftSyncCommandRequest { reason, ..command })?;
        if result.stopped {
            match reason {
                NETWORK_PBFT_SYNC_STOP_REASON_COMPLETED => {
                    self.finish_sync_batch(SyncBatchOutcome::Completed, None);
                    self.sync_log.retry_recovered(finalized_period);
                }
                NETWORK_PBFT_SYNC_STOP_REASON_TRANSPORT_FAILED => {
                    self.finish_sync_batch(
                        SyncBatchOutcome::TransportFailed,
                        Some("request_failed"),
                    );
                }
                _ => self.finish_sync_batch(SyncBatchOutcome::Disconnected, None),
            }
            self.sync_log.interrupt_retries();
        }
        self.sync_session.as_mut().unwrap().retry = None;
        Ok(())
    }

    pub(super) fn end_host_sync(&mut self) {
        let _ = self.stop_sync(NETWORK_PBFT_SYNC_STOP_REASON_DISCONNECTED);
        self.finish_sync_batch(SyncBatchOutcome::Disconnected, None);
        let peers: Vec<_> = self
            .peers
            .values()
            .map(|peer| peer.session.clone())
            .collect();
        for peer in peers {
            let _ = self.close_sync(&peer);
        }
    }

    fn continue_sync(
        &mut self,
        retry: Retry,
        remote_period: Option<u64>,
        due_retry: Option<SyncRetryReason>,
        source_id: Option<u64>,
    ) -> Result<()> {
        let Some(session) = self.sync_session.as_ref() else {
            return Ok(());
        };
        if !self.socket.is_live(&session.peer) {
            return Ok(());
        }
        let lane = session.lane;
        let kind = match (retry, remote_period) {
            (Retry::Complete, _) => 5,
            (Retry::Continue(_), Some(_)) => 6,
            (Retry::Continue(_), None) => 7,
        };
        let mut command = match self.sync_command(kind, session) {
            Ok(command) => command,
            Err(error)
                if matches!(
                    error.downcast_ref::<rustaxa_storage::StorageCoordinationError>(),
                    Some(rustaxa_storage::StorageCoordinationError::ReadUnavailable)
                ) =>
            {
                // The timer has not submitted a command yet. Keep its retry count.
                self.sync_session.as_mut().unwrap().retry = Some(PendingRetry {
                    due: Instant::now() + SYNC_RETRY,
                    retry,
                    remote_period,
                    source_id,
                });
                if due_retry.is_some() {
                    return Err(error);
                }
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        command.remote_period = remote_period.unwrap_or_default();
        if let Retry::Continue(count) = retry {
            command.retry_count = count;
        }
        let next_period = command
            .syncing_period
            .checked_add(1)
            .context("sync period overflow")?;
        let finalized_period = command.finalized_period;
        let sync_queue_size = command.sync_queue_size;
        let outcome = self.client.apply_pbft_sync_command(command)?;
        if outcome.accepted
            && let Some(reason) = due_retry
            && let Some(metrics) = self.sync_metrics.as_ref()
        {
            metrics
                .lock()
                .expect("sync metrics lock")
                .record_retry(reason);
        }
        if outcome.retry {
            let reason = retry.reason().as_str();
            self.finish_sync_batch_log("waiting_for_finalization", Some(reason));
            self.sync_log
                .retry(Instant::now(), reason, finalized_period, sync_queue_size);
            let next = match retry {
                Retry::Complete => Retry::Complete,
                Retry::Continue(count) => Retry::Continue(count + 1),
            };
            self.sync_session.as_mut().unwrap().retry = Some(PendingRetry {
                due: Instant::now() + SYNC_RETRY,
                retry: next,
                remote_period: None,
                source_id: None,
            });
        } else if outcome.request_next {
            self.finish_sync_batch(SyncBatchOutcome::Queued, None);
            self.request_sync_period(next_period, source_id)?;
            self.sync_log.retry_recovered(finalized_period);
        } else if outcome.stopped {
            if kind == 7 {
                self.finish_sync_batch(
                    SyncBatchOutcome::RetryExhausted,
                    Some(retry.reason().as_str()),
                );
                self.sync_log.interrupt_retries();
            } else {
                self.finish_sync_batch(SyncBatchOutcome::Completed, None);
                self.sync_log.retry_recovered(finalized_period);
            }
        }
        if outcome.restart_sync {
            self.start_pbft_sync(lane, source_id)?;
        }
        if outcome.request_pending_dag_if_idle
            && !self.query.pbft_sync_status(self.now_ms())?.active
        {
            let source = self.egress_id()?;
            self.packet_observation.correlate_egress(source, source_id);
            let result = self.request_pending_dag_from_peers(lane, source);
            self.packet_observation.clear_egress_correlation();
            result?;
        }
        Ok(())
    }

    pub(super) fn retry_sync(&mut self, now: Instant) -> Result<()> {
        let retry = self.sync_session.as_mut().and_then(|session| {
            if session.retry.is_some_and(|pending| pending.due <= now) {
                session.retry.take()
            } else {
                None
            }
        });
        if let Some(pending) = retry {
            self.continue_sync(
                pending.retry,
                pending.remote_period,
                Some(pending.retry.reason()),
                pending.source_id,
            )?;
        }
        Ok(())
    }

    pub(super) fn tick_sync(&mut self) -> Result<()> {
        let Some(session) = self.sync_session.as_ref() else {
            return Ok(());
        };
        let sync = self.query.pbft_sync_status(self.now_ms())?;
        if !sync.active {
            return Ok(());
        }
        let lane = session.lane;
        let outcome = self
            .client
            .apply_pbft_sync_command(self.sync_command(4, session)?)?;
        if outcome.expired {
            self.finish_sync_batch(SyncBatchOutcome::TimedOut, Some("peer_inactive"));
            self.sync_log.interrupt_retries();
            self.sync_log.peer_stalled(
                Instant::now(),
                sync.inactive_for_ms,
                sync.target_chain_size,
            );
        }
        if outcome.restart_sync {
            self.start_pbft_sync(lane, None)?;
        }
        Ok(())
    }

    pub(super) fn close_sync(&mut self, peer: &PeerRef) -> Result<()> {
        let exact = self
            .sync_session
            .as_ref()
            .filter(|session| session.peer == *peer)
            .map(|session| (session.lane, session.generation));
        let command = NetworkPbftSyncCommandRequest {
            kind: 3,
            now_ms: self.now_ms(),
            generation: exact.map_or(0, |(_, generation)| generation),
            peer_id: peer.node.0.0,
            peer_session_id: peer.session.0,
            source: 0,
            reason: 0,
            sync_queue_size: 0,
            syncing_period: 0,
            finalized_period: 0,
            remote_period: 0,
            sync_level_size: 0,
            retry_count: 0,
            retry_delay_ms: 0,
        };
        let outcome = self.client.apply_pbft_sync_command(command);
        if exact.is_some() {
            self.finish_sync_batch(SyncBatchOutcome::Disconnected, Some("peer_disconnected"));
        }
        let outcome = outcome?;
        if let Some((lane, _)) = exact {
            self.sync_log.interrupt_retries();
            self.sync_session = None;
            if outcome.restart_sync {
                self.start_pbft_sync(lane, None)?;
            }
        }
        Ok(())
    }
}

/// Sends the request for a started generation and stops it if validation or transport fails.
fn execute_sync_effect<Executor>(
    executor: &mut Executor,
    effect: &NetworkEffect,
    outcome: &NetworkPbftSyncStartOutcome,
    send: impl FnOnce(&mut Executor, &[u8]) -> Result<()>,
    stop: impl FnOnce(&mut Executor, u8) -> Result<()>,
) -> Result<()> {
    let expected = sync_request_payload(outcome.request_period);
    let result = if outcome.peer_id == effect.peer_id
        && outcome.request_period == effect.sync_start
        && expected == effect.payload_bytes
    {
        send(executor, &effect.payload_bytes)
    } else {
        Err(anyhow::anyhow!(
            "PBFT sync effect disagrees with its native generation"
        ))
    };
    if result.is_err() {
        stop(executor, NETWORK_PBFT_SYNC_STOP_REASON_TRANSPORT_FAILED)?;
    }
    result
}

fn sync_request_payload(period: u64) -> Vec<u8> {
    let mut packet = rlp::RlpStream::new_list(1);
    packet.append(&period);
    packet.out().to_vec()
}
