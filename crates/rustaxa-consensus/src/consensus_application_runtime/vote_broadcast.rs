//! Dispatches scheduled vote gossip and checks exact host acknowledgements.

use super::*;

impl ConsensusApplicationRuntime {
    /// Dispatches one scheduled gossip batch and validates every host report.
    ///
    /// Exact report identities and batch invariants are terminal. A typed host
    /// rejection returns `None`, leaving cadence counters unchanged so the next
    /// daemon tick retries the same eligible payload family.
    pub(super) fn dispatch_scheduled_gossip<T: ConsensusTransportPort>(
        &self,
        generation: u64,
        batch: &MaybeBroadcastVotesBatch,
        transport: &T,
        pbft: &PbftService,
        mut owner_generation: Option<u64>,
    ) -> Result<Option<MaybeBroadcastVotesCommit>> {
        let mut acknowledgements = Vec::with_capacity(batch.requests.len());
        for request in &batch.requests {
            let effect_id = self.next_effect_in_scope(generation)?;
            let packet = match request {
                ConsensusVoteTransportRequest::Vote {
                    canonical_vote_rlp,
                    proposed_block_rlp,
                    rebroadcast,
                    ..
                } => ProposalEgressPacket::Vote(
                    GossipVoteRequest {
                        effect_id,
                        vote_rlp: canonical_vote_rlp.clone(),
                        proposed_block_rlp: proposed_block_rlp.clone().unwrap_or_default(),
                        rebroadcast: *rebroadcast,
                    },
                    (request.family()
                        == crate::maybe_broadcast_votes::VoteBroadcastFamily::OwnVote)
                        .then_some(crate::pbft_service::VoteHandoffSource::Scheduled),
                ),
                ConsensusVoteTransportRequest::VoteBundle {
                    canonical_votes_bundle_rlp,
                    rebroadcast,
                    ..
                } => ProposalEgressPacket::VoteBundle(GossipVoteBundleRequest {
                    effect_id,
                    votes_bundle_rlp: canonical_votes_bundle_rlp.clone(),
                    rebroadcast: *rebroadcast,
                }),
                ConsensusVoteTransportRequest::PillarVote {
                    canonical_pillar_vote_rlp,
                    rebroadcast,
                    ..
                } => ProposalEgressPacket::Pillar(GossipPillarVoteRequest {
                    effect_id,
                    pillar_vote_rlp: canonical_pillar_vote_rlp.clone(),
                    rebroadcast: *rebroadcast,
                }),
            };
            let (succeeded, error_code) = if let Some(generation_at_start) = owner_generation {
                match self.send_persisted_proposal(
                    generation_at_start,
                    vec![packet],
                    pbft,
                    transport,
                    true,
                )? {
                    OwnedVoteTransport::Completed(next) => owner_generation = Some(next),
                    OwnedVoteTransport::Stale | OwnedVoteTransport::Incomplete => return Ok(None),
                }
                (true, String::new())
            } else {
                let report = packet.send(transport, pbft)?;
                self.validate_report(effect_id, report.effect_id)?;
                (report.succeeded, report.error_code)
            };
            acknowledgements.push(VoteBroadcastAcknowledgement {
                request_id: request.request_id(),
                family: request.family(),
                succeeded,
                error_code,
            });
        }
        validate_maybe_broadcast_votes_acknowledgements(batch, &acknowledgements)
    }
}
