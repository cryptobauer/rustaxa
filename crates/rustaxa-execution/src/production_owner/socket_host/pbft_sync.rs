//! Correlates native PBFT sync commands and timers with one socket session.

mod diagnostics;

use super::*;
use diagnostics::SyncBatch;
pub(super) use diagnostics::SyncLog;
use rustaxa_consensus::{
    network::service::*,
    pbft_service::{PbftSyncIngressAction, PbftSyncIngressSource},
};

#[cfg(test)]
mod tests;

const SYNC_RETRY: Duration = Duration::from_millis(10);

pub(super) struct SyncSession {
    peer: PeerRef,
    lane: u32,
    generation: u64,
    retry: Option<(Instant, Retry)>,
    batch: Option<SyncBatch>,
}

#[derive(Clone, Copy)]
enum Retry {
    Complete,
    Continue(u32),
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
                    let outcome = self
                        .client
                        .ingest_pbft_blocks_bundle(payload, source.packet_id)?;
                    if outcome.status != NETWORK_INGRESS_STATUS_ACCEPTED {
                        self.malicious_disconnect(&source.peer);
                    }
                }
            }
            _ => unreachable!("PBFT sync packet family"),
        }
        Ok(())
    }

    pub(super) fn start_pbft_sync(&mut self, lane: u32) -> Result<bool> {
        if let Some(outcome) = self.begin_sync_session(lane, None)? {
            self.request_sync_period(outcome.request_period)?;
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
            .map(PeerState::sync_candidate)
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
            state.dag.reset_synced();
            self.sync_session = Some(SyncSession {
                peer: state.session.clone(),
                lane,
                generation: outcome.generation,
                retry: None,
                batch: None,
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

    pub(super) fn send_sync_effect(
        &mut self,
        effect: &NetworkEffect,
        peer: &PeerRef,
    ) -> Result<()> {
        let outcome = self
            .begin_sync_session(effect.transport_lane, Some(peer))?
            .context("PBFT sync effect did not start a generation")?;
        self.begin_sync_batch(outcome.request_period);
        execute_sync_effect(
            self,
            effect,
            &outcome,
            |worker, payload| {
                worker
                    .socket
                    .send(peer, PacketType::GetPbftSyncPacket, payload)
            },
            Self::stop_sync,
        )
    }

    fn request_sync_period(&mut self, period: u64) -> Result<()> {
        let peer = self
            .sync_session
            .as_ref()
            .context("PBFT sync session absent")?
            .peer
            .clone();
        self.begin_sync_batch(period);
        let send = (|| {
            let state = self
                .peers
                .get(&peer.node)
                .context("PBFT sync source left")?;
            ensure!(
                state.session == peer && period <= state.chain_size,
                "PBFT sync period unavailable"
            );
            self.socket.send(
                &peer,
                PacketType::GetPbftSyncPacket,
                &sync_request_payload(period),
            )
        })();
        if send.is_err() {
            self.stop_sync(NETWORK_PBFT_SYNC_STOP_REASON_TRANSPORT_FAILED)?;
        }
        send
    }

    fn begin_sync_batch(&mut self, period: u64) {
        if let Some(session) = &mut self.sync_session {
            session.batch = SyncBatch::begin(&session.peer, session.generation, period);
        }
    }

    fn finish_sync_batch(&mut self, outcome: &str, retry_reason: Option<&str>) {
        if let Some(session) = &mut self.sync_session
            && let Some(batch) = session.batch.take()
        {
            batch.finish(&session.peer, session.generation, outcome, retry_reason);
        }
    }

    fn sync_command(
        &self,
        kind: u8,
        session: &SyncSession,
    ) -> Result<NetworkPbftSyncCommandRequest> {
        let local = self.query.consensus_live_status()?;
        Ok(NetworkPbftSyncCommandRequest {
            kind,
            now_ms: self.now_ms(),
            generation: session.generation,
            peer_id: session.peer.node.0.0,
            peer_session_id: session.peer.session.0,
            source: NETWORK_PBFT_SYNC_SOURCE_ACTIVE,
            reason: NETWORK_PBFT_SYNC_STOP_REASON_NONE,
            sync_queue_size: local.sync_queue_size,
            syncing_period: local.syncing_period,
            finalized_period: local.finalized_chain_size,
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
                    self.finish_sync_batch("completed", None);
                    self.sync_log.retry_recovered(finalized_period);
                }
                NETWORK_PBFT_SYNC_STOP_REASON_TRANSPORT_FAILED => {
                    self.finish_sync_batch("transport_failed", Some("request_failed"))
                }
                _ => self.finish_sync_batch("disconnected", None),
            }
            self.sync_log.interrupt_retries();
        }
        self.sync_session.as_mut().unwrap().retry = None;
        Ok(())
    }

    pub(super) fn end_host_sync(&mut self) {
        let _ = self.stop_sync(NETWORK_PBFT_SYNC_STOP_REASON_DISCONNECTED);
        let peers: Vec<_> = self
            .peers
            .values()
            .map(|peer| peer.session.clone())
            .collect();
        for peer in peers {
            let _ = self.close_sync(&peer);
        }
    }

    fn receive_sync(&mut self, source: &PacketSource, payload: &[u8]) -> Result<()> {
        let Some(session) = self
            .sync_session
            .as_ref()
            .filter(|session| session.peer == source.peer)
        else {
            return Ok(());
        };
        let span = session.batch.as_ref().map(SyncBatch::span);
        let _apply = span.as_ref().map(tracing::Span::enter);
        let result = self.apply_sync_packet(source, payload);
        if result.is_err() {
            self.finish_sync_batch("failed", Some("ingress_failed"));
        }
        result
    }

    fn apply_sync_packet(&mut self, source: &PacketSource, payload: &[u8]) -> Result<()> {
        let session = self
            .sync_session
            .as_ref()
            .context("PBFT sync session absent")?;
        let admitted = self
            .client
            .apply_pbft_sync_command(self.sync_command(0, session)?)?;
        if !admitted.accepted || admitted.generation != session.generation {
            return Ok(());
        }
        let generation = session.generation;
        let peer_id = source.peer.node.0.0;
        let mut result = self.client.begin_pbft_sync_ingress(
            payload,
            source.packet_id,
            peer_id,
            generation,
            Vec::new(),
        )?;
        while result.action == PbftSyncIngressAction::AwaitingSlashing {
            let effect = result
                .slashing_transaction_effect
                .as_ref()
                .context("missing slashing effect")?;
            let submitted = self.submit_slashing_transaction(effect);
            let continuation = self.client.report_pbft_sync_ingress_slashing(
                effect.proof_hash,
                submitted.as_ref().copied().unwrap_or(false),
                PbftSyncIngressSource {
                    payload_id: source.packet_id,
                    peer_id,
                    generation,
                },
            )?;
            submitted?;
            result = continuation;
        }
        if !self.socket.is_live(&source.peer) {
            return Ok(());
        }
        if let Some(batch) = self
            .sync_session
            .as_mut()
            .and_then(|session| session.batch.as_mut())
        {
            batch.record(result.period, result.action);
        }
        if result.action == PbftSyncIngressAction::EnqueuedContinue {
            self.sync_log.peer_resumed(result.period);
        }
        match result.action {
            PbftSyncIngressAction::Malicious => {
                self.finish_sync_batch("rejected", Some(&result.error_code));
                self.malicious_disconnect(&source.peer);
                return Ok(());
            }
            PbftSyncIngressAction::Drop => return Ok(()),
            _ => {}
        }
        let state = self
            .peers
            .get_mut(&source.peer.node)
            .context("PBFT sync peer left")?;
        state.dag_level = state.dag_level.max(result.max_dag_level);
        state.mark_known(
            NETWORK_OBJECT_KIND_PBFT_BLOCK,
            result.block_hash.0,
            self.transaction_cache_size,
        )?;
        state.chain_size = state.chain_size.max(result.period);
        if result.action == PbftSyncIngressAction::SyncComplete {
            return self.continue_sync(Retry::Complete, None);
        }
        if result.action == PbftSyncIngressAction::StopSyncing {
            return self.stop_sync(NETWORK_PBFT_SYNC_STOP_REASON_COMPLETED);
        }
        self.client
            .apply_pbft_sync_command(self.sync_command(1, self.sync_session.as_ref().unwrap())?)?;
        if result.current_cert_present {
            self.continue_sync(Retry::Complete, None)?;
        } else if result.last_block {
            self.continue_sync(Retry::Continue(0), Some(result.period))?;
        }
        Ok(())
    }

    fn continue_sync(&mut self, retry: Retry, remote_period: Option<u64>) -> Result<()> {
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
        let mut command = self.sync_command(kind, session)?;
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
        if outcome.retry {
            let reason = match retry {
                Retry::Complete => "finalization_queue_not_empty",
                Retry::Continue(_) => "finalization_queue_backlog",
            };
            self.finish_sync_batch("waiting_for_finalization", Some(reason));
            self.sync_log
                .retry(Instant::now(), reason, finalized_period, sync_queue_size);
            let next = match retry {
                Retry::Complete => Retry::Complete,
                Retry::Continue(count) => Retry::Continue(count + 1),
            };
            self.sync_session.as_mut().unwrap().retry = Some((Instant::now() + SYNC_RETRY, next));
        } else if outcome.request_next {
            self.finish_sync_batch("queued", None);
            self.request_sync_period(next_period)?;
            self.sync_log.retry_recovered(finalized_period);
        } else if outcome.stopped {
            if kind == 7 {
                self.finish_sync_batch("retry_exhausted", Some("finalization_queue_backlog"));
                self.sync_log.interrupt_retries();
            } else {
                self.finish_sync_batch("completed", None);
                self.sync_log.retry_recovered(finalized_period);
            }
        }
        if outcome.restart_sync {
            self.start_pbft_sync(lane)?;
        }
        if outcome.request_pending_dag_if_idle
            && !self.query.pbft_sync_status(self.now_ms())?.active
        {
            let source = self.egress_id()?;
            self.request_pending_dag_from_peers(lane, source)?;
        }
        Ok(())
    }

    pub(super) fn retry_sync(&mut self, now: Instant) -> Result<()> {
        let retry = self.sync_session.as_mut().and_then(|session| {
            if session.retry.is_some_and(|(due, _)| due <= now) {
                session.retry.take().map(|(_, retry)| retry)
            } else {
                None
            }
        });
        if let Some(retry) = retry {
            self.continue_sync(retry, None)?;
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
            self.finish_sync_batch("timed_out", Some("peer_inactive"));
            self.sync_log.interrupt_retries();
            self.sync_log.peer_stalled(
                Instant::now(),
                sync.inactive_for_ms,
                sync.target_chain_size,
            );
        }
        if outcome.restart_sync {
            self.start_pbft_sync(lane)?;
        }
        Ok(())
    }

    pub(super) fn close_sync(&mut self, peer: &PeerRef) -> Result<()> {
        let exact = self
            .sync_session
            .as_ref()
            .filter(|session| session.peer == *peer);
        let command = NetworkPbftSyncCommandRequest {
            kind: 3,
            now_ms: self.now_ms(),
            generation: exact.map_or(0, |session| session.generation),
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
        let outcome = self.client.apply_pbft_sync_command(command)?;
        if let Some(lane) = exact.map(|session| session.lane) {
            self.finish_sync_batch("disconnected", Some("peer_disconnected"));
            self.sync_log.interrupt_retries();
            self.sync_session = None;
            if outcome.restart_sync {
                self.start_pbft_sync(lane)?;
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
