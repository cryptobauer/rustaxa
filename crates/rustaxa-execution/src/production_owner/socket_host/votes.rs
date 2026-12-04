//! Routes native vote admission, bundle requests, and accepted vote relay.

use rustaxa_consensus::network::service::NETWORK_INGRESS_STATUS_MALFORMED_PACKET;

use super::*;
use rustaxa_network::telemetry::PacketOutcome;

impl Worker {
    /// Admits one vote or bundle, or serves one bundle request for the exact source.
    pub(super) fn vote_packet(&mut self, source: &PacketSource, payload: &[u8]) -> Result<()> {
        let lane = source.capability_version;
        let packet_id = source.packet_id;
        let peer_id = source.peer.node.0.0;
        let decision = match source.packet_type {
            PacketType::GetNextVotesSyncPacket => self
                .client
                .ingest_pbft_next_votes_bundle_request(NetworkPbftNextVotesBundlePacketRequest {
                    transport_lane: lane,
                    peer_id,
                    source_payload_id: packet_id,
                    packet_rlp: payload,
                })?,
            PacketType::GetPillarVotesBundlePacket => self
                .client
                .ingest_pillar_votes_bundle_request(NetworkGetPillarVotesBundlePacketRequest {
                    transport_lane: lane,
                    peer_id,
                    source_payload_id: packet_id,
                    packet_rlp: payload,
                })?,
            _ => return self.admit_vote_packet(source, payload),
        };
        self.observe_native_decision(decision.status);
        let targets = self.source_targets(&source.peer);
        self.drain_effects(lane, packet_id, &targets)?;
        if decision.status == NETWORK_INGRESS_STATUS_MALFORMED_PACKET
            && self.socket.is_live(&source.peer)
        {
            self.mark_malicious(&source.peer);
            self.disconnect_packet_peer(&source.peer, BAD_PROTOCOL);
        }
        Ok(())
    }

    fn admit_vote_packet(&mut self, source: &PacketSource, payload: &[u8]) -> Result<()> {
        let Some(state) = self
            .peers
            .get(&source.peer.node)
            .filter(|state| state.session == source.peer)
        else {
            self.observe_packet_outcome(PacketOutcome::DomainIgnored);
            return Ok(());
        };
        let request = NetworkConsensusPacketRequest {
            transport_lane: source.capability_version,
            peer_id: source.peer.node.0.0,
            source_payload_id: source.packet_id,
            packet_rlp: payload,
            peer_pbft_chain_size: state.chain_size,
            current_period: 0,
            current_round: 0,
            current_step: 0,
            max_future_period_delta: self.vote_accepting_periods,
            max_future_round_delta: self.vote_accepting_rounds,
            max_future_step_delta: self.vote_accepting_steps,
            validate_max_round_step: source.packet_type == PacketType::VotePacket,
            can_request_pbft_sync: true,
            can_request_next_votes_sync: true,
        };
        let (report, packet_error, relay_family) = {
            let mut observe = self.packet_observation.pbft_observer(source);
            let observe = observe
                .as_mut()
                .map(|observe| observe as &mut dyn FnMut(u64, [u8; 32]));
            match source.packet_type {
                PacketType::VotePacket => (
                    self.client.ingest_pbft_vote_packet_observed(
                        request,
                        &self.slashing_submitters,
                        observe,
                    ),
                    "NETWORK_PBFT_VOTE_PACKET_",
                    Some(NETWORK_EGRESS_FAMILY_PBFT_VOTE),
                ),
                PacketType::VotesBundlePacket => (
                    self.client.ingest_pbft_votes_bundle_packet_observed(
                        request,
                        &self.slashing_submitters,
                        observe,
                    ),
                    "NETWORK_PBFT_VOTES_BUNDLE_",
                    Some(NETWORK_EGRESS_FAMILY_PBFT_VOTES_BUNDLE),
                ),
                PacketType::PillarVotePacket => (
                    self.client.ingest_pillar_vote_packet(request),
                    "NETWORK_PILLAR_VOTE_PACKET_",
                    Some(NETWORK_EGRESS_FAMILY_PILLAR_VOTE),
                ),
                PacketType::PillarVotesBundlePacket => (
                    self.client.ingest_pillar_votes_bundle_packet(request),
                    "NETWORK_PILLAR_VOTES_BUNDLE_PACKET_",
                    None,
                ),
                _ => anyhow::bail!("unexpected vote packet type {:?}", source.packet_type),
            }
        };

        let targets = self.source_targets(&source.peer);
        let report = match report {
            Ok(report) => report,
            Err(error) => {
                let drain =
                    self.drain_effects(source.capability_version, source.packet_id, &targets);
                if error
                    .chain()
                    .any(|cause| cause.to_string().starts_with(packet_error))
                {
                    self.observe_packet_outcome(PacketOutcome::DomainRejected);
                    self.malicious_disconnect(&source.peer);
                    return drain.map(|_| ());
                }
                return Err(error);
            }
        };

        self.observe_packet_outcome(if report.malicious || report.rejected_count > 0 {
            PacketOutcome::DomainRejected
        } else if report.accepted_count > 0 {
            PacketOutcome::DomainAccepted
        } else if report.duplicate_count > 0 {
            PacketOutcome::DomainDuplicate
        } else {
            PacketOutcome::DomainIgnored
        });
        let slashing = self.report_vote_slashing(&report.slashing_transactions);
        let drain = self.drain_effects(source.capability_version, source.packet_id, &targets);
        slashing?;
        drain?;
        if let Some(chain_size) = report.peer_pbft_chain_size
            && let Some(state) = self.peers.get_mut(&source.peer.node)
            && state.session == source.peer
        {
            state.chain_size = state.chain_size.max(chain_size);
        }
        if report.malicious {
            self.malicious_disconnect(&source.peer);
            return Ok(());
        }
        if let Some(family) = relay_family
            && !report.egress_payload_bytes.is_empty()
        {
            self.plan_relay(NetworkEgressPrepareRequest {
                family,
                transport_lane: source.capability_version,
                source_payload_id: source.packet_id,
                source_peer_id: source.peer.node.0.0,
                rebroadcast: false,
                object_hash: [0; 32],
                payload_bytes: report.egress_payload_bytes,
                related_payload_bytes: Vec::new(),
            })?;
        }
        Ok(())
    }
}
