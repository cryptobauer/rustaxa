//! Handles DAG sync replies and requests for exact peer sessions.

use super::*;

impl Worker {
    pub(super) fn dag_sync_packet(&mut self, source: &PacketSource, payload: &[u8]) -> Result<()> {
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

    pub(super) fn finish_dag_sync(
        &mut self,
        source: &PacketSource,
        report: NetworkDagSyncIngressReport,
        start_pbft_sync: impl FnOnce(&mut Self, u32, Option<u64>) -> Result<bool>,
    ) -> Result<()> {
        for block in &report.blocks {
            if block.accepted || block.duplicate {
                self.resolve_dag_repair(block.block_hash, report.response_period);
            }
        }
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
                state.dag.synced = true;
                state.dag.synced_at = Some(DagSyncStamp::now(report.response_period));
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

    pub(super) fn get_dag_sync_packet(
        &mut self,
        source: &PacketSource,
        payload: &[u8],
    ) -> Result<()> {
        let Some(state) = self.current_dag_peer(&source.peer) else {
            self.observe_packet_outcome(PacketOutcome::DomainIgnored);
            return Ok(());
        };
        let decision = self.client.ingest_get_dag_sync_request(
            NetworkGetDagSyncContext {
                transport_lane: source.capability_version,
                peer_id: source.peer.node.0.0,
                source_payload_id: source.packet_id,
                request_allowed: true,
            },
            payload,
            state
                .dag
                .served_at
                .filter(|stamp| stamp.cooldown_active())
                .map(|stamp| stamp.period),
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
}
