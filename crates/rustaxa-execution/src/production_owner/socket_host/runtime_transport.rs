//! Connects consensus runtime producers directly to ordered Rust socket effects.

use super::*;
use rustaxa_consensus::network::service::{
    NETWORK_EGRESS_FAMILY_DAG_BLOCK, NETWORK_EGRESS_FAMILY_PBFT_VOTE,
    NETWORK_EGRESS_FAMILY_PBFT_VOTES_BUNDLE, NETWORK_EGRESS_FAMILY_PILLAR_VOTE,
    NETWORK_EGRESS_FAMILY_PILLAR_VOTES_REQUEST,
};

impl ProductionNetworkHost {
    fn plan_runtime(
        &self,
        effect_id: ConsensusEffectId,
        family: u8,
        rebroadcast: bool,
        hash: [u8; 32],
        payload: &[u8],
        related: &[u8],
    ) -> Result<ConsensusTransportReport> {
        // The native proposal lease is thread-local. Plan and acknowledge on
        // the runtime caller's thread, with the same socket writer as ingress.
        let result = self.with_worker(|worker| {
            [6, 5].into_iter().try_for_each(|lane| {
                worker.plan_egress(NetworkEgressPrepareRequest {
                    family,
                    transport_lane: lane,
                    source_payload_id: effect_id.sequence,
                    source_peer_id: [0; 64],
                    rebroadcast,
                    object_hash: hash,
                    payload_bytes: payload.to_vec(),
                    related_payload_bytes: related.to_vec(),
                })
            })
        });
        Ok(runtime_report(effect_id, result))
    }
}

impl ConsensusTransportPort for ProductionNetworkHost {
    fn gossip_vote(&self, request: &GossipVoteRequest) -> Result<ConsensusTransportReport> {
        self.plan_runtime(
            request.effect_id,
            NETWORK_EGRESS_FAMILY_PBFT_VOTE,
            request.rebroadcast,
            [0; 32],
            &request.vote_rlp,
            &request.proposed_block_rlp,
        )
    }

    fn gossip_vote_bundle(
        &self,
        request: &GossipVoteBundleRequest,
    ) -> Result<ConsensusTransportReport> {
        self.plan_runtime(
            request.effect_id,
            NETWORK_EGRESS_FAMILY_PBFT_VOTES_BUNDLE,
            request.rebroadcast,
            [0; 32],
            &request.votes_bundle_rlp,
            &[],
        )
    }

    fn gossip_pillar_vote(
        &self,
        request: &GossipPillarVoteRequest,
    ) -> Result<ConsensusTransportReport> {
        self.plan_runtime(
            request.effect_id,
            NETWORK_EGRESS_FAMILY_PILLAR_VOTE,
            request.rebroadcast,
            [0; 32],
            &request.pillar_vote_rlp,
            &[],
        )
    }

    fn request_pillar_votes(
        &self,
        request: &RequestPillarVotes,
    ) -> Result<ConsensusTransportReport> {
        let result = self.with_worker(|worker| {
            let local = worker.query.consensus_live_status()?;
            let source = worker.egress_id()?;
            worker.plan_egress(NetworkEgressPrepareRequest {
                family: NETWORK_EGRESS_FAMILY_PILLAR_VOTES_REQUEST,
                transport_lane: 0,
                source_payload_id: source,
                source_peer_id: [0; 64],
                rebroadcast: false,
                object_hash: request.hash,
                payload_bytes: request.period.to_be_bytes().to_vec(),
                related_payload_bytes: local.syncing_period.to_be_bytes().to_vec(),
            })
        });
        Ok(runtime_report(request.effect_id, result))
    }

    fn gossip_dag_block(
        &self,
        request: &GossipDagBlockRequest,
    ) -> Result<ConsensusTransportReport> {
        self.plan_runtime(
            request.effect_id,
            NETWORK_EGRESS_FAMILY_DAG_BLOCK,
            false,
            request.block_hash,
            &request.block_rlp,
            &[],
        )
    }

    fn transport_status(&self) -> ConsensusTransportStatus {
        ConsensusTransportStatus {
            available: !self.stop.load(Ordering::Acquire),
            packet_queue_over_limit: self.runtime.queue_over_limit.load(Ordering::Acquire),
        }
    }

    fn report_malicious_peer(
        &self,
        request: &ReportMaliciousPeerRequest,
    ) -> Result<ConsensusTransportReport> {
        let peer = self
            .runtime
            .sync
            .read()
            .expect("sync snapshot lock")
            .peer
            .as_ref()
            .filter(|(peer, generation)| {
                peer.node == NodeId::new(request.peer_id) && *generation == request.sync_generation
            })
            .cloned();
        let outcome = peer.map_or(Ok(()), |source| {
            self.malicious_reports.try_send(source).map_err(Into::into)
        });
        Ok(runtime_report(request.effect_id, outcome))
    }
}

fn runtime_report(effect_id: ConsensusEffectId, result: Result<()>) -> ConsensusTransportReport {
    ConsensusTransportReport {
        effect_id,
        succeeded: result.is_ok(),
        error_code: result
            .err()
            .map(|error| format!("{error:#}"))
            .unwrap_or_default(),
    }
}
