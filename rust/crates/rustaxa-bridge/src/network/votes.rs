//! Converts canonical PBFT and pillar vote packets and their admission reports.

use super::{
    consensus_packet_request_to_domain, slashing_submitters_to_domain,
    slashing_transaction_effect_to_ffi, to_bridge_network_ingress_decision,
};
use crate::ffi::{rustaxa_ffi, BridgeConsensusNetworkApi};
use ethereum_types::H256;

fn vote_packet_result(
    result: anyhow::Result<rustaxa_consensus::NetworkVotePacketReport>,
    prefix: &str,
) -> anyhow::Result<rustaxa_ffi::NetworkVotePacketReport> {
    let report = match result {
        Ok(report) => report,
        Err(error) => {
            let Some(error_code) = error
                .chain()
                .map(ToString::to_string)
                .find(|code| code.starts_with(prefix))
            else {
                return Err(error);
            };
            rustaxa_consensus::NetworkVotePacketReport {
                status: 1,
                error_code,
                malicious: true,
                ..Default::default()
            }
        }
    };
    Ok(rustaxa_ffi::NetworkVotePacketReport {
        status: report.status,
        error_code: report.error_code,
        malicious: report.malicious,
        queued_effect_count: report.queued_effect_count,
        accepted_count: report.accepted_count,
        duplicate_count: report.duplicate_count,
        rejected_count: report.rejected_count,
        has_peer_pbft_chain_size: report.peer_pbft_chain_size.is_some(),
        peer_pbft_chain_size: report.peer_pbft_chain_size.unwrap_or_default(),
        egress_payload_bytes: report.egress_payload_bytes,
        slashing_transactions: report
            .slashing_transactions
            .into_iter()
            .map(slashing_transaction_effect_to_ffi)
            .collect(),
    })
}

impl BridgeConsensusNetworkApi {
    /// Decodes and admits a complete canonical PBFT vote packet in native code.
    pub fn consensus_network_ingest_pbft_vote_packet(
        &self,
        request: rustaxa_ffi::NetworkConsensusPacketRequest,
        slashing_submitters: Vec<rustaxa_ffi::SlashingSubmitterIdentity>,
    ) -> anyhow::Result<rustaxa_ffi::NetworkVotePacketReport> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            let report = api.ingest_pbft_vote_packet(
                consensus_packet_request_to_domain(request),
                &slashing_submitters_to_domain(slashing_submitters),
            );
            vote_packet_result(report, "NETWORK_PBFT_VOTE_PACKET_")
        })
    }

    /// Decodes and admits a complete optimized PBFT votes-bundle packet in native code.
    pub fn consensus_network_ingest_pbft_votes_bundle_packet(
        &self,
        request: rustaxa_ffi::NetworkConsensusPacketRequest,
        slashing_submitters: Vec<rustaxa_ffi::SlashingSubmitterIdentity>,
    ) -> anyhow::Result<rustaxa_ffi::NetworkVotePacketReport> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            let report = api.ingest_pbft_votes_bundle_packet(
                consensus_packet_request_to_domain(request),
                &slashing_submitters_to_domain(slashing_submitters),
            );
            vote_packet_result(report, "NETWORK_PBFT_VOTES_BUNDLE_")
        })
    }

    /// Decodes and admits a complete canonical pillar-vote packet in native code.
    pub fn consensus_network_ingest_pillar_vote_packet(
        &self,
        request: rustaxa_ffi::NetworkConsensusPacketRequest,
    ) -> anyhow::Result<rustaxa_ffi::NetworkVotePacketReport> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            let report = api.ingest_pillar_vote_packet(consensus_packet_request_to_domain(request));
            vote_packet_result(report, "NETWORK_PILLAR_VOTE_PACKET_")
        })
    }

    /// Decodes and admits a complete optimized pillar-votes-bundle packet in native code.
    pub fn consensus_network_ingest_pillar_votes_bundle_packet(
        &self,
        request: rustaxa_ffi::NetworkConsensusPacketRequest,
    ) -> anyhow::Result<rustaxa_ffi::NetworkVotePacketReport> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            let report =
                api.ingest_pillar_votes_bundle_packet(consensus_packet_request_to_domain(request));
            vote_packet_result(report, "NETWORK_PILLAR_VOTES_BUNDLE_PACKET_")
        })
    }

    /// Routes one get-next-votes request and queues its native egress leaf.
    pub fn consensus_network_ingest_pbft_next_votes_bundle_request(
        &self,
        request: rustaxa_ffi::NetworkCanonicalRequestPacket,
    ) -> anyhow::Result<rustaxa_ffi::NetworkIngressDecision> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            Ok(to_bridge_network_ingress_decision(
                api.ingest_pbft_next_votes_bundle_request(
                    rustaxa_consensus::NetworkPbftNextVotesBundlePacketRequest {
                        transport_lane: request.transport_lane,
                        peer_id: request.peer_id,
                        source_payload_id: request.source_payload_id,
                        packet_rlp: request.packet_rlp,
                    },
                )?,
            ))
        })
    }

    /// Routes one pillar-vote bundle request through the native PBFT application root.
    pub fn consensus_network_ingest_pillar_votes_bundle_request(
        &self,
        request: rustaxa_ffi::NetworkCanonicalRequestPacket,
    ) -> anyhow::Result<rustaxa_ffi::NetworkIngressDecision> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            Ok(to_bridge_network_ingress_decision(
                api.ingest_pillar_votes_bundle_request(
                    rustaxa_consensus::NetworkGetPillarVotesBundlePacketRequest {
                        transport_lane: request.transport_lane,
                        peer_id: request.peer_id,
                        source_payload_id: request.source_payload_id,
                        packet_rlp: request.packet_rlp,
                    },
                )?,
            ))
        })
    }

    /// Correlates one verified-vote slashing submission with its native proof.
    pub fn consensus_network_report_verified_vote_slashing_submission(
        &self,
        proof_hash: &[u8; 32],
        transaction_inserted: bool,
    ) -> anyhow::Result<bool> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            api.report_verified_vote_slashing_transaction_submission(
                H256::from(*proof_hash),
                transaction_inserted,
            )
        })
    }
}
