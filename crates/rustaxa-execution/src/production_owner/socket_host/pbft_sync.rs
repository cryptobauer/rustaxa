//! Correlates native PBFT sync commands and timers with one socket session.

use super::*;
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
}

#[derive(Clone, Copy)]
enum Retry {
    Complete,
    Continue(u32),
}

impl Worker {
    pub(super) fn sync_peer(&self) -> Option<(PeerRef, u64)> {
        self.sync_session
            .as_ref()
            .map(|session| (session.peer.clone(), session.generation))
    }

    pub(super) fn now_ms(&self) -> u64 {
        self.clock_start.elapsed().as_millis() as u64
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

    pub(super) fn start_pbft_sync(&mut self, lane: u32, preferred: Option<&PeerRef>) -> Result<()> {
        if let Some(outcome) = self.begin_sync_session(lane, preferred)? {
            self.request_sync_period(outcome.request_period)?;
        }
        Ok(())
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
            });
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
        self.client
            .apply_pbft_sync_command(NetworkPbftSyncCommandRequest { reason, ..command })?;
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
        match result.action {
            PbftSyncIngressAction::Malicious => {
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
        let outcome = self.client.apply_pbft_sync_command(command)?;
        if outcome.retry {
            let next = match retry {
                Retry::Complete => Retry::Complete,
                Retry::Continue(count) => Retry::Continue(count + 1),
            };
            self.sync_session.as_mut().unwrap().retry = Some((Instant::now() + SYNC_RETRY, next));
        } else if outcome.request_next {
            self.request_sync_period(next_period)?;
        }
        if outcome.restart_sync {
            self.start_pbft_sync(lane, None)?;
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
        if !self.query.pbft_sync_status(self.now_ms())?.active {
            return Ok(());
        }
        let lane = session.lane;
        let outcome = self
            .client
            .apply_pbft_sync_command(self.sync_command(4, session)?)?;
        if outcome.restart_sync {
            self.start_pbft_sync(lane, None)?;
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
