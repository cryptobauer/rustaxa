//! Sends admitted proposal and vote effects through the transport port.

use super::*;

impl ConsensusApplicationRuntime {
    pub(in crate::consensus_application_runtime) fn send_persisted_proposal<
        T: ConsensusTransportPort,
    >(
        &self,
        generation: u64,
        packets: Vec<ProposalEgressPacket>,
        pbft: &PbftService,
        transport: &T,
        require_delivery: bool,
    ) -> Result<OwnedVoteTransport> {
        self.send_proposal_egress(
            ProposalEgressBatch::from_generation(generation, packets),
            pbft,
            transport,
            require_delivery,
        )
    }

    pub(in crate::consensus_application_runtime) fn send_proposal_egress<
        T: ConsensusTransportPort,
    >(
        &self,
        mut batch: ProposalEgressBatch,
        pbft: &PbftService,
        transport: &T,
        require_delivery: bool,
    ) -> Result<OwnedVoteTransport> {
        let ApplicationComposition::Production(source) = &self.composition else {
            bail!("PRODUCTION_PROPOSAL_OWNER_MISSING");
        };
        let mut generation = batch.generation();
        loop {
            let (packet, lease) = match batch.next(source, generation)? {
                NextProposalEgress::Exhausted => {
                    return Ok(OwnedVoteTransport::Completed(generation));
                }
                NextProposalEgress::Stale => return Ok(OwnedVoteTransport::Stale),
                NextProposalEgress::Send(packet, lease) => (packet, lease),
            };
            let request_id = packet.effect_id();
            let is_rewards = matches!(packet, ProposalEgressPacket::VoteBundle(_));
            let report = packet.send(transport, pbft);
            let completion = lease.finish()?;
            if let Some(token) = completion.pending {
                let _operation = self.composition.mutation()?;
                pbft.network_service().cancel_egress(token)?;
            }
            if let Some(lane) = completion.abandoned_lane {
                let _operation = self.composition.mutation()?;
                pbft.network_service()
                    .cancel_proposal_egress_effects(lane, request_id.sequence)?;
            }
            let report = report?;
            self.validate_report_in_scope(request_id, report.effect_id)?;
            if require_delivery && !report.succeeded {
                return Ok(OwnedVoteTransport::Incomplete);
            }
            ensure!(
                !is_rewards || report.succeeded,
                "CONSENSUS_PROPOSAL_REWARD_GOSSIP_FAILED: {}",
                report.error_code
            );
            if !completion.complete {
                if !completion.started
                    && !report.succeeded
                    && report.error_code == "TRANSPORT_UNAVAILABLE"
                {
                    let operation = self.composition.callback()?;
                    if operation.generation() != Some(generation) {
                        return Ok(OwnedVoteTransport::Stale);
                    }
                    continue;
                }
                ensure!(!report.succeeded, "PRODUCTION_PROPOSAL_EGRESS_INCOMPLETE");
                return Ok(OwnedVoteTransport::Incomplete);
            }
            generation = completion.generation;
        }
    }
}
