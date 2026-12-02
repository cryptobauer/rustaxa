//! Queues exact DAG sync and block effects selected by packet handling.

use super::*;

impl ConsensusNetworkApi {
    pub(super) fn enqueue_dag_sync_response(
        &mut self,
        context: &NetworkGetDagSyncContext,
        request_period: u64,
        response_period: u64,
        payload_bytes: Vec<u8>,
    ) -> NetworkIngressDecision {
        self.enqueue_effect(NetworkEffect {
            effect_id: 0,
            source_payload_id: context.source_payload_id,
            transport_lane: context.transport_lane,
            kind: NETWORK_EFFECT_KIND_SEND_PACKET,
            peer_id: context.peer_id,
            packet_kind: NETWORK_PACKET_KIND_DAG_SYNC,
            payload_bytes,
            object_kind: NETWORK_OBJECT_KIND_DAG_SYNC_EGRESS_REQUEST,
            object_hash: [0; 32],
            sync_kind: 0,
            sync_start: request_period,
            reason_code: 0,
            dependency_id: 0,
            period: response_period,
            round: 0,
        });
        NetworkIngressDecision {
            payload_id: context.source_payload_id,
            payload_accepted: true,
            routed: true,
            status: NETWORK_INGRESS_STATUS_ACCEPTED,
            error_code: String::new(),
            queued_effect_count: 1,
            application_effect_id: 0,
        }
    }

    pub(super) fn enqueue_pending_dag_request(
        &mut self,
        transport_lane: u32,
        source_payload_id: u64,
        peer_id: [u8; 64],
        period: u64,
        payload_bytes: Vec<u8>,
    ) -> NetworkIngressDecision {
        self.enqueue_effect(NetworkEffect {
            effect_id: 0,
            source_payload_id,
            transport_lane,
            kind: NETWORK_EFFECT_KIND_SEND_PACKET,
            peer_id,
            packet_kind: NETWORK_PACKET_KIND_GET_DAG_SYNC,
            payload_bytes,
            object_kind: NETWORK_OBJECT_KIND_DAG_SYNC_EGRESS_REQUEST,
            object_hash: [0; 32],
            sync_kind: 0,
            sync_start: period,
            reason_code: 0,
            dependency_id: 0,
            period,
            round: 0,
        });
        NetworkIngressDecision {
            payload_id: source_payload_id,
            payload_accepted: true,
            routed: true,
            status: NETWORK_INGRESS_STATUS_ACCEPTED,
            error_code: String::new(),
            queued_effect_count: 1,
            application_effect_id: 0,
        }
    }

    pub(super) fn enqueue_dag_block_effects(
        &mut self,
        context: &NetworkDagBlockIngressContext,
        report: &DagBlockIngressReport,
        transactions: &[Vec<u8>],
    ) -> Result<NetworkIngressDecision> {
        let before = self.pending_effects.len();
        for transaction in transactions {
            let envelope = LegacyTransactionEnvelope::decode(transaction)
                .context("NETWORK_DAG_TRANSACTION_DECODE")?;
            self.enqueue_effect(NetworkEffect {
                effect_id: 0,
                source_payload_id: context.source_payload_id,
                transport_lane: context.transport_lane,
                kind: NETWORK_EFFECT_KIND_MARK_PEER_KNOWN,
                peer_id: context.peer_id,
                packet_kind: 0,
                payload_bytes: Vec::new(),
                object_kind: NETWORK_OBJECT_KIND_TRANSACTION,
                object_hash: envelope.hash.0,
                sync_kind: 0,
                sync_start: 0,
                reason_code: 0,
                dependency_id: 0,
                period: 0,
                round: 0,
            });
        }
        self.enqueue_effect(NetworkEffect {
            effect_id: 0,
            source_payload_id: context.source_payload_id,
            transport_lane: context.transport_lane,
            kind: NETWORK_EFFECT_KIND_MARK_PEER_KNOWN,
            peer_id: context.peer_id,
            packet_kind: 0,
            payload_bytes: Vec::new(),
            object_kind: NETWORK_OBJECT_KIND_DAG_BLOCK,
            object_hash: report.block_hash.0,
            sync_kind: 0,
            sync_start: 0,
            reason_code: 0,
            dependency_id: 0,
            period: 0,
            round: 0,
        });
        Ok(NetworkIngressDecision {
            payload_id: context.source_payload_id,
            payload_accepted: true,
            routed: true,
            status: NETWORK_INGRESS_STATUS_ACCEPTED,
            error_code: String::new(),
            queued_effect_count: u32::try_from(self.pending_effects.len() - before)
                .unwrap_or(u32::MAX),
            application_effect_id: 0,
        })
    }

    /// Plans the legacy DAG rejection policy using only compact peer facts.
    ///
    /// The terminal action is authoritative and deliberately is not placed on
    /// the shared effect queue: DAG-sync execution can re-enter this API and
    /// must happen only after the caller releases its transport-lane lock.
    pub(super) fn plan_dag_block_rejection_decision(
        &self,
        context: &NetworkDagBlockIngressContext,
        reject_code: u32,
    ) -> Result<(NetworkIngressDecision, u8)> {
        let action = plan_dag_block_rejection(context, reject_code)?;
        let (status, error_code) = match action {
            NETWORK_DAG_REJECTION_ACTION_IGNORE => (
                NETWORK_INGRESS_STATUS_DAG_BLOCK_IGNORED,
                ERROR_DAG_BLOCK_IGNORED,
            ),
            NETWORK_DAG_REJECTION_ACTION_REQUEST_DAG_SYNC
            | NETWORK_DAG_REJECTION_ACTION_REQUEST_PENDING_DAG => (
                NETWORK_INGRESS_STATUS_DAG_BLOCK_SYNC_REQUESTED,
                ERROR_DAG_BLOCK_SYNC_REQUESTED,
            ),
            NETWORK_DAG_REJECTION_ACTION_DISCONNECT => (
                NETWORK_INGRESS_STATUS_DAG_BLOCK_DISCONNECT,
                ERROR_DAG_BLOCK_DISCONNECT,
            ),
            NETWORK_DAG_REJECTION_ACTION_MALICIOUS => (
                NETWORK_INGRESS_STATUS_DAG_BLOCK_MALICIOUS,
                ERROR_DAG_BLOCK_MALICIOUS,
            ),
            _ => (
                NETWORK_INGRESS_STATUS_DAG_BLOCK_REJECTED,
                ERROR_DAG_BLOCK_REJECTED,
            ),
        };
        Ok((
            NetworkIngressDecision {
                payload_id: context.source_payload_id,
                payload_accepted: context.source_payload_id != 0,
                routed: true,
                status,
                error_code: error_code.to_owned(),
                queued_effect_count: 0,
                application_effect_id: 0,
            },
            action,
        ))
    }

    pub(super) fn enqueue_dag_sync_ingress_effects(
        &mut self,
        context: &NetworkDagBlockIngressContext,
        reports: &[DagBlockIngressReport],
        transactions: &[Vec<u8>],
    ) -> Result<NetworkIngressDecision> {
        let before = self.pending_effects.len();
        for transaction in transactions {
            let envelope = LegacyTransactionEnvelope::decode(transaction)
                .context("NETWORK_DAG_SYNC_TRANSACTION_DECODE")?;
            self.enqueue_effect(NetworkEffect {
                effect_id: 0,
                source_payload_id: context.source_payload_id,
                transport_lane: context.transport_lane,
                kind: NETWORK_EFFECT_KIND_MARK_PEER_KNOWN,
                peer_id: context.peer_id,
                packet_kind: 0,
                payload_bytes: Vec::new(),
                object_kind: NETWORK_OBJECT_KIND_TRANSACTION,
                object_hash: envelope.hash.0,
                sync_kind: 0,
                sync_start: 0,
                reason_code: 0,
                dependency_id: 0,
                period: 0,
                round: 0,
            });
        }
        for report in reports {
            self.enqueue_effect(NetworkEffect {
                effect_id: 0,
                source_payload_id: context.source_payload_id,
                transport_lane: context.transport_lane,
                kind: NETWORK_EFFECT_KIND_MARK_PEER_KNOWN,
                peer_id: context.peer_id,
                packet_kind: 0,
                payload_bytes: Vec::new(),
                object_kind: NETWORK_OBJECT_KIND_DAG_BLOCK,
                object_hash: report.block_hash.0,
                sync_kind: 0,
                sync_start: 0,
                reason_code: 0,
                dependency_id: 0,
                period: 0,
                round: 0,
            });
        }
        Ok(NetworkIngressDecision {
            payload_id: context.source_payload_id,
            payload_accepted: true,
            routed: true,
            status: NETWORK_INGRESS_STATUS_ACCEPTED,
            error_code: String::new(),
            queued_effect_count: u32::try_from(self.pending_effects.len() - before)
                .unwrap_or(u32::MAX),
            application_effect_id: 0,
        })
    }
}
