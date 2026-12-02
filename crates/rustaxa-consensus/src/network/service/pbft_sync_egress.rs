//! Builds ordered effects for valid and rejected PBFT sync responses.

use super::*;

impl ConsensusNetworkApi {
    pub(super) fn reject_invalid_pbft_sync_request<P>(
        &mut self,
        request: &NetworkGetPbftSyncRequest<P>,
        height_to_sync: u64,
        status: u8,
        error_code: &str,
    ) -> NetworkIngressDecision {
        let report_id = self.enqueue_effect(NetworkEffect {
            effect_id: 0,
            source_payload_id: request.source_payload_id,
            transport_lane: request.tarcap_version,
            kind: NETWORK_EFFECT_KIND_REPORT_PEER,
            peer_id: request.peer_id,
            packet_kind: NETWORK_PACKET_KIND_GET_PBFT_SYNC,
            payload_bytes: Vec::new(),
            object_kind: NETWORK_OBJECT_KIND_PBFT_SYNC_EGRESS_REQUEST,
            object_hash: [0; 32],
            sync_kind: NETWORK_SYNC_KIND_PBFT_CHAIN,
            sync_start: height_to_sync,
            reason_code: NETWORK_REASON_INVALID_PBFT_SYNC_REQUEST,
            dependency_id: 0,
            period: height_to_sync,
            round: 0,
        });
        self.enqueue_effect(NetworkEffect {
            effect_id: 0,
            source_payload_id: request.source_payload_id,
            transport_lane: request.tarcap_version,
            kind: NETWORK_EFFECT_KIND_DISCONNECT_PEER,
            peer_id: request.peer_id,
            packet_kind: NETWORK_PACKET_KIND_GET_PBFT_SYNC,
            payload_bytes: Vec::new(),
            object_kind: NETWORK_OBJECT_KIND_PBFT_SYNC_EGRESS_REQUEST,
            object_hash: [0; 32],
            sync_kind: NETWORK_SYNC_KIND_PBFT_CHAIN,
            sync_start: height_to_sync,
            reason_code: NETWORK_REASON_INVALID_PBFT_SYNC_REQUEST,
            dependency_id: report_id,
            period: height_to_sync,
            round: 0,
        });
        NetworkIngressDecision {
            payload_id: request.source_payload_id,
            payload_accepted: request.source_payload_id != 0,
            routed: true,
            status,
            error_code: error_code.to_owned(),
            queued_effect_count: 2,
            application_effect_id: 0,
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Sync enqueue checks packet effects against the peer and the current sync state."
    )]
    pub(super) fn enqueue_pbft_sync_egress_effects<P>(
        &mut self,
        request: NetworkGetPbftSyncRequest<P>,
        height_to_sync: u64,
        sync_payloads: Vec<Vec<u8>>,
        proposal_payloads: Vec<Vec<u8>>,
        clear_peer_syncing: bool,
        status: u8,
        error_code: &str,
    ) -> NetworkIngressDecision {
        let before_effects = self.pending_effects.len();
        let mut final_sync_effect_id = 0;
        for (offset, payload_bytes) in sync_payloads.into_iter().enumerate() {
            final_sync_effect_id = self.enqueue_effect(NetworkEffect {
                effect_id: 0,
                source_payload_id: request.source_payload_id,
                transport_lane: request.tarcap_version,
                kind: NETWORK_EFFECT_KIND_SEND_PACKET,
                peer_id: request.peer_id,
                packet_kind: NETWORK_PACKET_KIND_PBFT_SYNC,
                payload_bytes,
                object_kind: NETWORK_OBJECT_KIND_PBFT_PERIOD_DATA,
                object_hash: [0; 32],
                sync_kind: NETWORK_SYNC_KIND_PBFT_CHAIN,
                sync_start: height_to_sync,
                reason_code: 0,
                dependency_id: 0,
                period: height_to_sync.saturating_add(offset as u64),
                round: 0,
            });
        }
        if clear_peer_syncing && final_sync_effect_id != 0 {
            self.enqueue_effect(NetworkEffect {
                effect_id: 0,
                source_payload_id: request.source_payload_id,
                transport_lane: request.tarcap_version,
                kind: NETWORK_EFFECT_KIND_CLEAR_PEER_SYNCING,
                peer_id: request.peer_id,
                packet_kind: NETWORK_PACKET_KIND_PBFT_SYNC,
                payload_bytes: Vec::new(),
                object_kind: NETWORK_OBJECT_KIND_PBFT_SYNC_EGRESS_REQUEST,
                object_hash: [0; 32],
                sync_kind: NETWORK_SYNC_KIND_PBFT_CHAIN,
                sync_start: height_to_sync,
                reason_code: 0,
                dependency_id: 0,
                period: 0,
                round: 0,
            });
        }
        for payload_bytes in proposal_payloads {
            self.enqueue_effect(NetworkEffect {
                effect_id: 0,
                source_payload_id: request.source_payload_id,
                transport_lane: request.tarcap_version,
                kind: NETWORK_EFFECT_KIND_SEND_PACKET,
                peer_id: request.peer_id,
                packet_kind: NETWORK_PACKET_KIND_PBFT_BLOCKS_BUNDLE,
                payload_bytes,
                object_kind: NETWORK_OBJECT_KIND_PBFT_BLOCK,
                object_hash: [0; 32],
                sync_kind: NETWORK_SYNC_KIND_PBFT_CHAIN,
                sync_start: height_to_sync,
                reason_code: 0,
                dependency_id: 0,
                period: 0,
                round: 0,
            });
        }
        NetworkIngressDecision {
            payload_id: request.source_payload_id,
            payload_accepted: request.source_payload_id != 0,
            routed: true,
            status,
            error_code: error_code.to_owned(),
            queued_effect_count: self.pending_effects.len().saturating_sub(before_effects) as u32,
            application_effect_id: 0,
        }
    }
}
