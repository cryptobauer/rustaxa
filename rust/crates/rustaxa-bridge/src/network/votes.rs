//! Converts canonical PBFT and pillar vote packets and their admission reports.

use super::{
    slashing_submitters_to_domain, slashing_transaction_effect_to_ffi,
    to_bridge_network_ingress_decision,
};
use crate::ffi::{rustaxa_ffi, BridgeConsensusNetworkApi};
use ethereum_types::H256;
use rustaxa_network::packet::PacketType;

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
    /// Routes retained PBFT and pillar votes through family-specific native admission.
    pub fn consensus_network_ingest_vote_packet(
        &self,
        packet: Box<crate::consensus_host_ports::BridgeIngressPacket>,
        current_session_id: u64,
        packet_type: u8,
        facts: rustaxa_ffi::NetworkVotePacketFacts,
        slashing_submitters: Vec<rustaxa_ffi::SlashingSubmitterIdentity>,
    ) -> anyhow::Result<rustaxa_ffi::NetworkVotePacketReport> {
        let kind = PacketType::try_from(packet_type)?;
        packet.dispatch(current_session_id, kind, |source, packet_rlp| {
            let request = rustaxa_consensus::NetworkConsensusPacketRequest {
                transport_lane: source.capability_version,
                peer_id: source.peer.node.0.to_fixed_bytes(),
                source_payload_id: source.packet_id,
                packet_rlp,
                peer_pbft_chain_size: facts.peer_pbft_chain_size,
                current_period: facts.current_period,
                current_round: facts.current_round,
                current_step: facts.current_step,
                max_future_period_delta: facts.max_future_period_delta,
                max_future_round_delta: facts.max_future_round_delta,
                max_future_step_delta: facts.max_future_step_delta,
                validate_max_round_step: facts.validate_max_round_step,
                can_request_pbft_sync: facts.can_request_pbft_sync,
                can_request_next_votes_sync: facts.can_request_next_votes_sync,
            };
            let submitters = slashing_submitters_to_domain(slashing_submitters);
            let (result, error_prefix) = match kind {
                PacketType::VotePacket => (
                    self.0.ingest_pbft_vote_packet(request, &submitters),
                    "NETWORK_PBFT_VOTE_PACKET_",
                ),
                PacketType::VotesBundlePacket => (
                    self.0.ingest_pbft_votes_bundle_packet(request, &submitters),
                    "NETWORK_PBFT_VOTES_BUNDLE_",
                ),
                PacketType::PillarVotePacket => (
                    self.0.ingest_pillar_vote_packet(request),
                    "NETWORK_PILLAR_VOTE_PACKET_",
                ),
                PacketType::PillarVotesBundlePacket => (
                    self.0.ingest_pillar_votes_bundle_packet(request),
                    "NETWORK_PILLAR_VOTES_BUNDLE_PACKET_",
                ),
                _ => anyhow::bail!("UNEXPECTED_RETAINED_VOTE_TYPE"),
            };
            vote_packet_result(result, error_prefix)
        })
    }

    /// Routes a retained vote-bundle request through its native PBFT or pillar owner.
    pub fn consensus_network_ingest_vote_bundle_request(
        &self,
        packet: Box<crate::consensus_host_ports::BridgeIngressPacket>,
        current_session_id: u64,
        packet_type: u8,
    ) -> anyhow::Result<rustaxa_ffi::NetworkIngressDecision> {
        let kind = PacketType::try_from(packet_type)?;
        let outcome =
            packet.dispatch(current_session_id, kind, |source, packet_rlp| match kind {
                PacketType::GetNextVotesSyncPacket => self.0.ingest_pbft_next_votes_bundle_request(
                    rustaxa_consensus::NetworkPbftNextVotesBundlePacketRequest {
                        transport_lane: source.capability_version,
                        peer_id: source.peer.node.0.to_fixed_bytes(),
                        source_payload_id: source.packet_id,
                        packet_rlp,
                    },
                ),
                PacketType::GetPillarVotesBundlePacket => {
                    self.0.ingest_pillar_votes_bundle_request(
                        rustaxa_consensus::NetworkGetPillarVotesBundlePacketRequest {
                            transport_lane: source.capability_version,
                            peer_id: source.peer.node.0.to_fixed_bytes(),
                            source_payload_id: source.packet_id,
                            packet_rlp,
                        },
                    )
                }
                _ => anyhow::bail!("UNEXPECTED_VOTE_BUNDLE_REQUEST_TYPE"),
            })?;
        Ok(to_bridge_network_ingress_decision(outcome))
    }

    /// Correlates one verified-vote slashing submission with its native proof.
    pub fn consensus_network_report_verified_vote_slashing_submission(
        &self,
        proof_hash: &[u8; 32],
        transaction_inserted: bool,
    ) -> anyhow::Result<bool> {
        self.0.report_verified_vote_slashing_transaction_submission(
            H256::from(*proof_hash),
            transaction_inserted,
        )
    }
}
