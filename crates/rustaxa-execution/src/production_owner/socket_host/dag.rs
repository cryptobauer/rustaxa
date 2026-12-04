//! Runs native DAG packet decisions for exact transport sessions.

mod admission_trace;

use admission_trace::dag_admission_trace;

use rustaxa_consensus::network::service::{
    NETWORK_DAG_REJECTION_ACTION_DISCONNECT, NETWORK_DAG_REJECTION_ACTION_IGNORE,
    NETWORK_DAG_REJECTION_ACTION_MALICIOUS, NETWORK_DAG_REJECTION_ACTION_NONE,
    NETWORK_DAG_REJECTION_ACTION_REQUEST_DAG_SYNC,
    NETWORK_DAG_REJECTION_ACTION_REQUEST_PENDING_DAG, NETWORK_EGRESS_FAMILY_DAG_BLOCK,
    NETWORK_INGRESS_STATUS_ACCEPTED, NETWORK_INGRESS_STATUS_DAG_BLOCK_REJECTED,
    NETWORK_INGRESS_STATUS_DAG_PACKET_MALFORMED, NETWORK_INGRESS_STATUS_DAG_SYNC_LOCAL_STALE,
    NETWORK_INGRESS_STATUS_DAG_SYNC_PERIOD_AHEAD, NETWORK_INGRESS_STATUS_DAG_SYNC_PERIOD_BEHIND,
    NETWORK_INGRESS_STATUS_DAG_SYNC_REQUEST_MALFORMED,
    NETWORK_INGRESS_STATUS_DAG_SYNC_REQUEST_THROTTLED, NETWORK_OBJECT_KIND_DAG_SYNC_EGRESS_REQUEST,
    NetworkDagSyncIngressReport,
};

use super::*;
use rustaxa_consensus::{DagIngressTrace, dag::DAG_VERIFY_REJECT_MISSING_TIP};
use rustaxa_network::telemetry::PacketOutcome;

const DAG_SYNC_LIMIT_SECONDS: u64 = 60;

/// DAG sync state belongs to one authenticated peer session.
#[derive(Default)]
pub(super) struct PeerDagState {
    synced_at: Option<Instant>,
    served_at: Option<Instant>,
    pending_period: Option<u64>,
    repair_needed: bool,
}

impl PeerDagState {
    /// Reports whether a DAG response has completed this session's sync.
    pub(super) fn synced(&self) -> bool {
        self.synced_at.is_some()
    }

    pub(super) fn needs_sync_on_status(&self) -> bool {
        self.pending_period.is_none() && (!self.synced() || self.repair_due())
    }

    pub(super) fn repair_due(&self) -> bool {
        self.repair_needed && self.sync_allowed()
    }

    /// Clears the synced flag before PBFT sync if DAG sync is allowed again.
    pub(super) fn reset_synced(&mut self) {
        if self.sync_allowed() {
            self.synced_at = None;
        }
    }

    fn sync_allowed(&self) -> bool {
        Self::delay_elapsed(self.synced_at)
    }

    fn delay_elapsed(previous: Option<Instant>) -> bool {
        previous.is_none_or(|previous| previous.elapsed().as_secs() > DAG_SYNC_LIMIT_SECONDS)
    }

    fn complete_request(&mut self, period: u64) {
        if self.pending_period == Some(period) {
            self.pending_period = None;
        }
    }
}

impl PeerState {
    /// Copies the compact facts needed by native PBFT and DAG peer selection.
    pub(super) fn sync_candidate(&self) -> NetworkPbftSyncPeerCandidate {
        NetworkPbftSyncPeerCandidate {
            peer_id: self.session.node.0.0,
            pbft_chain_size: self.chain_size,
            dag_level: self.dag_level,
            is_light_node: self.light_node,
            light_node_history: self.light_history,
            peer_dag_synced: self.dag.synced(),
            peer_dag_syncing: self.dag.pending_period.is_some(),
            dag_sync_allowed: self.dag.sync_allowed(),
        }
    }
}

impl Worker {
    /// Routes a retained v5 or v6 DAG packet through its native application API.
    pub(super) fn dag_packet(&mut self, source: &PacketSource, payload: &[u8]) -> Result<()> {
        match source.packet_type {
            PacketType::DagBlockPacket => self.dag_block_packet(source, payload),
            PacketType::DagSyncPacket => self.dag_sync_packet(source, payload),
            PacketType::GetDagSyncPacket => self.get_dag_sync_packet(source, payload),
            _ => anyhow::bail!("unexpected DAG packet type"),
        }
    }

    fn dag_block_packet(&mut self, source: &PacketSource, payload: &[u8]) -> Result<()> {
        let Some(state) = self.current_dag_peer(&source.peer) else {
            self.observe_packet_outcome(PacketOutcome::DomainIgnored);
            return Ok(());
        };
        let context = NetworkDagBlockIngressContext {
            transport_lane: source.capability_version,
            peer_id: source.peer.node.0.0,
            source_payload_id: source.packet_id,
            rebroadcast: true,
            peer_dag_synced: state.dag.synced(),
            dag_sync_allowed: state.dag.sync_allowed(),
            transactions_dropped: self.query.transaction_pool_status()?.transactions_dropped,
            pending_dag_request: state.dag.pending_period.is_some(),
            local_pbft_syncing: self.query.consensus_live_status()?.syncing_period != 0,
        };
        let sync_on_cooldown = context.peer_dag_synced && !context.dag_sync_allowed;
        let admission_stage = self.start_packet_stage(
            "native_handler",
            "dag_admission",
            self.packet_observation.handler,
        );
        let mut trace = dag_admission_trace(
            &mut self.packet_observation.capture,
            admission_stage,
            source,
        );
        let report = self.client.ingest_dag_block_packet_observed(
            context,
            payload,
            trace
                .as_mut()
                .map(|trace| trace as &mut dyn DagIngressTrace),
        );
        if report.is_err() {
            self.end_packet_stage(admission_stage, PacketOutcome::HandlerError.label());
        }
        let report = report?;
        if let Some(admission) = report
            .admission
            .as_ref()
            .filter(|admission| !admission.accepted && !admission.duplicate)
        {
            tracing::debug!(target: "rustaxa::network", event = "dag_ingress_rejected",
                peer = %format_args!("{:#x}", source.peer.node.0), session = source.peer.session.0,
                block = %format_args!("{:#x}", admission.block_hash), level = admission.block_level,
                reject_code = admission.reject_code, action = report.rejection_action,
                "DAG ingress refused block");
        }
        if report
            .admission
            .as_ref()
            .is_some_and(|admission| admission.duplicate)
        {
            self.observe_packet_outcome(PacketOutcome::DomainDuplicate);
        } else {
            self.observe_native_decision(report.decision.status);
        }
        let outcome = self
            .packet_observation
            .outcome
            .unwrap_or(PacketOutcome::DomainAccepted);
        self.end_packet_stage(admission_stage, outcome.label());
        if let Some(block) = report
            .admission
            .as_ref()
            .filter(|block| block.observe_block)
        {
            self.observe_committed_dag(block.observation.as_ref(), false);
            if self.observations.is_some() {
                self.observe(NetworkObservation::Dag(block.block_rlp.clone()));
            }
        }
        self.drain_effects(
            source.capability_version,
            report.decision.payload_id,
            &self.source_targets(&source.peer),
        )?;
        if let Some(admission) = report.admission {
            if let Some(state) = self.current_dag_peer_mut(&source.peer) {
                state.dag_level = state.dag_level.max(admission.block_level);
                if admission.reject_code == DAG_VERIFY_REJECT_MISSING_TIP
                    && report.rejection_action == NETWORK_DAG_REJECTION_ACTION_IGNORE
                    && sync_on_cooldown
                {
                    state.dag.repair_needed = true;
                }
            }
            if admission.accepted && admission.gossip_block {
                self.plan_relay(NetworkEgressPrepareRequest {
                    family: NETWORK_EGRESS_FAMILY_DAG_BLOCK,
                    transport_lane: source.capability_version,
                    source_payload_id: source.packet_id,
                    source_peer_id: source.peer.node.0.0,
                    rebroadcast: true,
                    object_hash: admission.block_hash.0,
                    payload_bytes: admission.block_rlp,
                    related_payload_bytes: Vec::new(),
                })?;
            }
        }
        match report.rejection_action {
            NETWORK_DAG_REJECTION_ACTION_NONE | NETWORK_DAG_REJECTION_ACTION_IGNORE => Ok(()),
            NETWORK_DAG_REJECTION_ACTION_REQUEST_DAG_SYNC
            | NETWORK_DAG_REJECTION_ACTION_REQUEST_PENDING_DAG => {
                if report.rejection_action == NETWORK_DAG_REJECTION_ACTION_REQUEST_DAG_SYNC
                    && let Some(state) = self.current_dag_peer_mut(&source.peer)
                {
                    state.dag.reset_synced();
                }
                self.request_pending_dag(&source.peer, source.packet_id)
            }
            NETWORK_DAG_REJECTION_ACTION_DISCONNECT => {
                self.disconnect_packet_peer(&source.peer, USER_REASON);
                Ok(())
            }
            NETWORK_DAG_REJECTION_ACTION_MALICIOUS => {
                self.malicious_disconnect(&source.peer);
                Ok(())
            }
            action => anyhow::bail!("unexpected native DAG rejection action {action}"),
        }
    }

    fn dag_sync_packet(&mut self, source: &PacketSource, payload: &[u8]) -> Result<()> {
        if self.current_dag_peer(&source.peer).is_none() {
            self.observe_packet_outcome(PacketOutcome::DomainIgnored);
            return Ok(());
        }
        let admission_stage = self.start_packet_stage(
            "native_handler",
            "dag_admission",
            self.packet_observation.handler,
        );
        let mut trace = dag_admission_trace(
            &mut self.packet_observation.capture,
            admission_stage,
            source,
        );
        let report = self.client.ingest_dag_sync_packet_observed(
            NetworkDagBlockIngressContext::sync_response(
                source.capability_version,
                source.peer.node.0.0,
                source.packet_id,
            ),
            payload,
            trace
                .as_mut()
                .map(|trace| trace as &mut dyn DagIngressTrace),
        );
        if report.is_err() {
            self.end_packet_stage(admission_stage, PacketOutcome::HandlerError.label());
        }
        let mut report = report?;
        self.observe_native_decision(report.decision.status);
        let outcome = self
            .packet_observation
            .outcome
            .unwrap_or(PacketOutcome::DomainAccepted);
        self.end_packet_stage(admission_stage, outcome.label());
        for transaction in report
            .transactions
            .iter()
            .filter(|member| member.observe_transaction)
        {
            self.observe(NetworkObservation::Transaction(
                transaction.submission.transaction_hash.0,
            ));
        }
        for block in report.blocks.iter_mut().filter(|block| block.observe_block) {
            self.observe_committed_dag(block.observation.as_ref(), true);
            self.observe(NetworkObservation::Dag(std::mem::take(
                &mut block.block_rlp,
            )));
        }
        self.drain_effects(
            source.capability_version,
            report.decision.payload_id,
            &self.source_targets(&source.peer),
        )?;
        self.finish_dag_sync(source, report, Self::start_pbft_sync)
    }

    fn observe_committed_dag(&mut self, block: Option<&DagBlockObservation>, historical: bool) {
        let Some(block) = block.filter(|_| self.observers.dag.is_some()) else {
            return;
        };
        let stage = self.start_packet_stage(
            "dag_admission",
            "dag_observer",
            self.packet_observation.handler,
        );
        if let Some(observer) = &self.observers.dag {
            observer(block, historical);
        }
        self.end_packet_stage(stage, "observation_offered");
    }

    fn finish_dag_sync(
        &mut self,
        source: &PacketSource,
        report: NetworkDagSyncIngressReport,
        start_pbft_sync: impl FnOnce(&mut Self, u32, Option<u64>) -> Result<bool>,
    ) -> Result<()> {
        let Some(state) = self.current_dag_peer_mut(&source.peer) else {
            return Ok(());
        };
        match report.decision.status {
            NETWORK_INGRESS_STATUS_DAG_SYNC_LOCAL_STALE => {
                state.dag.complete_request(report.request_period);
            }
            NETWORK_INGRESS_STATUS_DAG_SYNC_PERIOD_AHEAD => {
                state.chain_size = state.chain_size.max(report.response_period);
                state.dag.complete_request(report.request_period);
                if start_pbft_sync(self, source.capability_version, Some(source.packet_id))? {
                    tracing::debug!(target: "rustaxa::sync", event = "dag_sync_batch",
                        request_period = report.request_period, response_period = report.response_period,
                        outcome = "pbft_handoff", "DAG sync handed off to PBFT sync");
                }
            }
            NETWORK_INGRESS_STATUS_DAG_PACKET_MALFORMED
            | NETWORK_INGRESS_STATUS_DAG_BLOCK_REJECTED
            | NETWORK_INGRESS_STATUS_DAG_SYNC_PERIOD_BEHIND => {
                self.malicious_disconnect(&source.peer);
            }
            NETWORK_INGRESS_STATUS_ACCEPTED => {
                let accepted_block_count = report.blocks.len();
                for block in report.blocks {
                    state.dag_level = state.dag_level.max(block.block_level);
                }
                state.dag.synced_at = Some(Instant::now());
                state.dag.repair_needed = false;
                state.dag.complete_request(report.request_period);
                tracing::debug!(target: "rustaxa::sync", event = "dag_sync_batch",
                    request_period = report.request_period, response_period = report.response_period,
                    accepted_block_count, outcome = "accepted", "Accepted DAG sync response");
            }
            status => anyhow::bail!("unexpected native DAG-sync status {status}"),
        }
        Ok(())
    }

    fn get_dag_sync_packet(&mut self, source: &PacketSource, payload: &[u8]) -> Result<()> {
        let Some(state) = self.current_dag_peer(&source.peer) else {
            self.observe_packet_outcome(PacketOutcome::DomainIgnored);
            return Ok(());
        };
        let decision = self.client.ingest_get_dag_sync_request(
            NetworkGetDagSyncContext {
                transport_lane: source.capability_version,
                peer_id: source.peer.node.0.0,
                source_payload_id: source.packet_id,
                request_allowed: PeerDagState::delay_elapsed(state.dag.served_at),
            },
            payload,
        )?;
        self.observe_native_decision(decision.status);
        self.drain_effects(
            source.capability_version,
            decision.payload_id,
            &self.source_targets(&source.peer),
        )?;
        if matches!(
            decision.status,
            NETWORK_INGRESS_STATUS_DAG_SYNC_REQUEST_MALFORMED
                | NETWORK_INGRESS_STATUS_DAG_SYNC_REQUEST_THROTTLED
        ) {
            self.malicious_disconnect(&source.peer);
        }
        Ok(())
    }

    /// Requests the local period's pending DAG blocks from the exact source.
    pub(super) fn request_pending_dag(&mut self, source: &PeerRef, source_id: u64) -> Result<()> {
        let Some(state) = self.current_dag_peer(source) else {
            return Ok(());
        };
        let lane = state.lane;
        let decision = self.client.request_pending_dag_blocks(
            lane,
            source_id,
            NetworkPendingDagBlocksRequestFacts {
                local_pbft_syncing_period: self.query.consensus_live_status()?.syncing_period,
                has_explicit_peer: true,
                explicit_peer: state.sync_candidate(),
                candidates: Vec::new(),
            },
        )?;
        self.drain_effects(lane, decision.payload_id, &self.source_targets(source))
    }

    /// Lets the native owner select a pending DAG source on the completed PBFT sync lane.
    pub(super) fn request_pending_dag_from_peers(
        &mut self,
        lane: u32,
        source_id: u64,
    ) -> Result<()> {
        let states: Vec<_> = self
            .peers
            .values()
            .filter(|state| {
                state.lane == lane && state.ready && self.socket.is_live(&state.session)
            })
            .collect();
        let Some(first) = states.first() else {
            return Ok(());
        };
        let decision = self.client.request_pending_dag_blocks(
            lane,
            source_id,
            NetworkPendingDagBlocksRequestFacts {
                local_pbft_syncing_period: self.query.consensus_live_status()?.syncing_period,
                has_explicit_peer: false,
                explicit_peer: first.sync_candidate(),
                candidates: states.iter().map(|state| state.sync_candidate()).collect(),
            },
        )?;
        let targets = states
            .into_iter()
            .map(|state| (state.session.node, state.session.clone()))
            .collect();
        self.drain_effects(lane, decision.payload_id, &targets)
    }

    /// Sends the native sync effect and applies its session-local bookkeeping.
    pub(super) fn send_dag_sync_effect(
        &mut self,
        peer: &PeerRef,
        kind: PacketType,
        effect: &NetworkEffect,
    ) -> Result<()> {
        ensure!(
            effect.object_kind == NETWORK_OBJECT_KIND_DAG_SYNC_EGRESS_REQUEST,
            "unexpected DAG sync object kind"
        );
        if !self.socket.is_live(peer) {
            self.packet_observation
                .expired_send(effect.source_payload_id, peer, kind);
            anyhow::bail!("DAG sync target session expired");
        }
        let state = self
            .peers
            .get_mut(&peer.node)
            .filter(|state| state.session == *peer && state.ready)
            .context("DAG sync target session expired")?;
        match kind {
            PacketType::GetDagSyncPacket => {
                ensure!(
                    state.dag.pending_period.is_none(),
                    "DAG sync already pending"
                );
                state.dag.pending_period = Some(effect.period);
                let result = self.packet_observation.send(
                    &mut self.socket,
                    effect.source_payload_id,
                    peer,
                    kind,
                    &effect.payload_bytes,
                );
                if result.is_err() {
                    state.dag.complete_request(effect.period);
                }
                result
            }
            PacketType::DagSyncPacket => {
                if effect.sync_start == effect.period {
                    state.syncing = false;
                    state.dag.served_at = Some(Instant::now());
                }
                self.send_packet_observed(
                    effect.source_payload_id,
                    peer,
                    kind,
                    &effect.payload_bytes,
                )
            }
            _ => anyhow::bail!("unexpected DAG sync effect packet type"),
        }
    }

    fn current_dag_peer(&self, peer: &PeerRef) -> Option<&PeerState> {
        self.peers
            .get(&peer.node)
            .filter(|state| state.session == *peer && state.ready && self.socket.is_live(peer))
    }

    fn current_dag_peer_mut(&mut self, peer: &PeerRef) -> Option<&mut PeerState> {
        if !self.socket.is_live(peer) {
            return None;
        }
        self.peers
            .get_mut(&peer.node)
            .filter(|state| state.session == *peer && state.ready)
    }
}

#[cfg(test)]
mod tests;
