//! Converts canonical PBFT and pillar vote packets and their admission reports.

use super::{
    consensus_packet_request_to_domain, empty_slashing_transaction_effect,
    slashing_submitters_to_domain, slashing_transaction_effect_to_ffi,
    to_bridge_network_ingress_decision,
};
use crate::ffi::{rustaxa_ffi, BridgeConsensusNetworkApi};
use ethereum_types::H256;
use rustaxa_consensus::pbft_vote_progress::PbftVoteProgressIntent;

fn to_bridge_pbft_vote_admission_outcome(
    value: rustaxa_consensus::NetworkPbftVoteAdmissionOutcome,
) -> rustaxa_ffi::NetworkPbftVoteAdmissionOutcome {
    let decision = to_bridge_network_ingress_decision(value.decision);
    let Some(admission) = value.admission else {
        return rustaxa_ffi::NetworkPbftVoteAdmissionOutcome {
            decision,
            has_admission: false,
            accepted: false,
            already_present: false,
            mark_vote_known: false,
            gossip_vote: false,
            report_slashing: false,
            has_slashing_transaction_effect: false,
            slashing_transaction_effect: empty_slashing_transaction_effect(),
        };
    };
    let transition_published = admission.transaction.transition_published;
    let add = admission.transaction.outcome.add_outcome.as_ref();
    let intents = admission
        .transaction
        .outcome
        .execution
        .as_ref()
        .map(|execution| execution.pipeline_step.progress_plan.intents.as_slice())
        .unwrap_or_default();
    let slashing_transaction_effect = admission.slashing_transaction_effect;
    rustaxa_ffi::NetworkPbftVoteAdmissionOutcome {
        decision,
        has_admission: true,
        accepted: transition_published
            && admission.validation.accepted
            && add.is_some_and(|outcome| outcome.inserted),
        already_present: transition_published
            && add.is_some_and(|outcome| outcome.duplicate_vote_hash),
        mark_vote_known: transition_published
            && intents
                .iter()
                .any(|intent| matches!(intent, PbftVoteProgressIntent::MarkKnown { .. })),
        gossip_vote: transition_published
            && intents
                .iter()
                .any(|intent| matches!(intent, PbftVoteProgressIntent::GossipVote { .. })),
        report_slashing: slashing_transaction_effect.is_some(),
        has_slashing_transaction_effect: slashing_transaction_effect.is_some(),
        slashing_transaction_effect: slashing_transaction_effect
            .map(slashing_transaction_effect_to_ffi)
            .unwrap_or_else(empty_slashing_transaction_effect),
    }
}

fn to_bridge_pbft_vote_packet_report(
    value: rustaxa_consensus::NetworkPbftVotePacketReport,
) -> rustaxa_ffi::NetworkPbftVotePacketReport {
    rustaxa_ffi::NetworkPbftVotePacketReport {
        status: 0,
        error_code: String::new(),
        malicious: false,
        outcomes: value
            .outcomes
            .into_iter()
            .map(to_bridge_pbft_vote_admission_outcome)
            .collect(),
        has_peer_pbft_chain_size: value.has_peer_pbft_chain_size,
        peer_pbft_chain_size: value.peer_pbft_chain_size,
        egress_payload_bytes: value.egress_payload_bytes,
    }
}

fn vote_packet_result<T, U>(
    result: anyhow::Result<T>,
    prefix: &str,
    success: impl FnOnce(T) -> U,
    failure: impl FnOnce(String) -> U,
) -> anyhow::Result<U> {
    match result {
        Ok(report) => Ok(success(report)),
        Err(error) => {
            let code = error
                .chain()
                .map(ToString::to_string)
                .find(|message| message.starts_with(prefix));
            code.map(failure).ok_or(error)
        }
    }
}

fn pbft_peer_packet_error_report(error_code: String) -> rustaxa_ffi::NetworkPbftVotePacketReport {
    rustaxa_ffi::NetworkPbftVotePacketReport {
        status: 1,
        error_code,
        malicious: true,
        outcomes: Vec::new(),
        has_peer_pbft_chain_size: false,
        peer_pbft_chain_size: 0,
        egress_payload_bytes: Vec::new(),
    }
}

fn to_bridge_pillar_vote_admission_outcome(
    value: rustaxa_consensus::NetworkPillarVoteAdmissionOutcome,
) -> rustaxa_ffi::NetworkPillarVoteAdmissionOutcome {
    let decision = to_bridge_network_ingress_decision(value.decision);
    let Some(admission) = value.admission else {
        return rustaxa_ffi::NetworkPillarVoteAdmissionOutcome {
            decision,
            has_admission: false,
            status: 0,
            accepted: false,
            duplicate: false,
            conflict_found: false,
            vote_hash: [0; 32],
            conflicting_vote_hash: [0; 32],
        };
    };
    rustaxa_ffi::NetworkPillarVoteAdmissionOutcome {
        decision,
        has_admission: true,
        status: admission.status,
        accepted: admission.accepted,
        duplicate: admission.duplicate,
        conflict_found: admission.conflict_found,
        vote_hash: admission.vote_hash,
        conflicting_vote_hash: admission.conflicting_vote_hash,
    }
}

fn to_bridge_pillar_vote_packet_report(
    value: rustaxa_consensus::NetworkPillarVotePacketReport,
) -> rustaxa_ffi::NetworkPillarVotePacketReport {
    rustaxa_ffi::NetworkPillarVotePacketReport {
        status: 0,
        error_code: String::new(),
        malicious: false,
        outcomes: value
            .outcomes
            .into_iter()
            .map(to_bridge_pillar_vote_admission_outcome)
            .collect(),
    }
}

fn pillar_peer_packet_error_report(
    error_code: String,
) -> rustaxa_ffi::NetworkPillarVotePacketReport {
    rustaxa_ffi::NetworkPillarVotePacketReport {
        status: 1,
        error_code,
        malicious: true,
        outcomes: Vec::new(),
    }
}

impl BridgeConsensusNetworkApi {
    /// Decodes and admits a complete canonical PBFT vote packet in native code.
    pub fn consensus_network_ingest_pbft_vote_packet(
        &self,
        request: rustaxa_ffi::NetworkConsensusPacketRequest,
        slashing_submitters: Vec<rustaxa_ffi::SlashingSubmitterIdentity>,
    ) -> anyhow::Result<rustaxa_ffi::NetworkPbftVotePacketReport> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            let report = api.ingest_pbft_vote_packet(
                consensus_packet_request_to_domain(request),
                &slashing_submitters_to_domain(slashing_submitters),
            );
            vote_packet_result(
                report,
                "NETWORK_PBFT_VOTE_PACKET_",
                to_bridge_pbft_vote_packet_report,
                pbft_peer_packet_error_report,
            )
        })
    }

    /// Decodes and admits a complete optimized PBFT votes-bundle packet in native code.
    pub fn consensus_network_ingest_pbft_votes_bundle_packet(
        &self,
        request: rustaxa_ffi::NetworkConsensusPacketRequest,
        slashing_submitters: Vec<rustaxa_ffi::SlashingSubmitterIdentity>,
    ) -> anyhow::Result<rustaxa_ffi::NetworkPbftVotePacketReport> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            let report = api.ingest_pbft_votes_bundle_packet(
                consensus_packet_request_to_domain(request),
                &slashing_submitters_to_domain(slashing_submitters),
            );
            vote_packet_result(
                report,
                "NETWORK_PBFT_VOTES_BUNDLE_",
                to_bridge_pbft_vote_packet_report,
                pbft_peer_packet_error_report,
            )
        })
    }

    /// Decodes and admits a complete canonical pillar-vote packet in native code.
    pub fn consensus_network_ingest_pillar_vote_packet(
        &self,
        request: rustaxa_ffi::NetworkConsensusPacketRequest,
    ) -> anyhow::Result<rustaxa_ffi::NetworkPillarVotePacketReport> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            let report = api.ingest_pillar_vote_packet(consensus_packet_request_to_domain(request));
            vote_packet_result(
                report,
                "NETWORK_PILLAR_VOTE_PACKET_",
                to_bridge_pillar_vote_packet_report,
                pillar_peer_packet_error_report,
            )
        })
    }

    /// Decodes and admits a complete optimized pillar-votes-bundle packet in native code.
    pub fn consensus_network_ingest_pillar_votes_bundle_packet(
        &self,
        request: rustaxa_ffi::NetworkConsensusPacketRequest,
    ) -> anyhow::Result<rustaxa_ffi::NetworkPillarVotePacketReport> {
        crate::ffi::dispatch_client!(self, NetworkBackend, api, {
            let report =
                api.ingest_pillar_votes_bundle_packet(consensus_packet_request_to_domain(request));
            vote_packet_result(
                report,
                "NETWORK_PILLAR_VOTES_BUNDLE_PACKET_",
                to_bridge_pillar_vote_packet_report,
                pillar_peer_packet_error_report,
            )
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
