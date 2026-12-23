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
            || Ok(false),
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
        stopping: impl Fn() -> Result<bool>,
    ) -> Result<OwnedVoteTransport> {
        let ApplicationComposition::Production(source) = &self.composition else {
            bail!("PRODUCTION_PROPOSAL_OWNER_MISSING");
        };
        let mut generation = batch.generation();
        loop {
            let next = batch.next(source, generation)?;
            if matches!(next, NextProposalEgress::Exhausted) {
                return Ok(OwnedVoteTransport::Completed(generation));
            }
            match self.send_proposal_packet(
                next,
                generation,
                pbft,
                transport,
                require_delivery,
                &stopping,
            )? {
                OwnedVoteTransport::Completed(current) => generation = current,
                outcome => return Ok(outcome),
            }
        }
    }

    pub(in crate::consensus_application_runtime) fn send_proposal_packet(
        &self,
        next: NextProposalEgress<'_>,
        generation: u64,
        pbft: &PbftService,
        transport: &impl ConsensusTransportPort,
        require_delivery: bool,
        stopping: impl FnOnce() -> Result<bool>,
    ) -> Result<OwnedVoteTransport> {
        let (packet, lease) = match next {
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
        if is_rewards && !report.succeeded {
            return reward_failure(completion.started, &report.error_code, stopping, || {
                let _operation = self.composition.callback()?;
                Ok(transport.transport_status().available)
            });
        }
        if !completion.complete {
            if !completion.started
                && !report.succeeded
                && report.error_code == "TRANSPORT_UNAVAILABLE"
            {
                let operation = self.composition.callback()?;
                if operation.generation() != Some(generation) {
                    return Ok(OwnedVoteTransport::Stale);
                }
                return Ok(OwnedVoteTransport::Completed(generation));
            }
            ensure!(!report.succeeded, "PRODUCTION_PROPOSAL_EGRESS_INCOMPLETE");
            return Ok(OwnedVoteTransport::Incomplete);
        }
        Ok(OwnedVoteTransport::Completed(completion.generation))
    }
}

// The supervisor can stop peer I/O after vote admission but before the
// first transport lane starts. A partial send must still report its error.
fn reward_failure(
    started: bool,
    error: &str,
    stopping: impl FnOnce() -> Result<bool>,
    available: impl FnOnce() -> Result<bool>,
) -> Result<OwnedVoteTransport> {
    if !started && error == "network scheduler stopped" && stopping()? && !available()? {
        return Ok(OwnedVoteTransport::Incomplete);
    }
    bail!("CONSENSUS_PROPOSAL_REWARD_GOSSIP_FAILED: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unstarted_reward_send_during_shutdown_can_be_cancelled() {
        for error in [
            "network scheduler stopped",
            "network scheduler lock poisoned",
            "TRANSPORT_UNAVAILABLE",
        ] {
            for started in [false, true] {
                for stopping in [false, true] {
                    for available in [false, true] {
                        let result =
                            reward_failure(started, error, || Ok(stopping), || Ok(available));
                        if (error, started, stopping, available)
                            == ("network scheduler stopped", false, true, false)
                        {
                            assert!(matches!(result, Ok(OwnedVoteTransport::Incomplete)));
                        } else {
                            let Err(failure) = result else {
                                panic!("transport failure was lost")
                            };
                            assert_eq!(
                                failure.to_string(),
                                format!("CONSENSUS_PROPOSAL_REWARD_GOSSIP_FAILED: {error}")
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn stop_and_transport_callback_errors_propagate() {
        let stopped = "network scheduler stopped";
        for result in [
            reward_failure(false, stopped, || bail!("callback failed"), || panic!()),
            reward_failure(false, stopped, || Ok(true), || bail!("callback failed")),
        ] {
            let Err(error) = result else {
                panic!("callback failure was lost")
            };
            assert_eq!(error.to_string(), "callback failed");
        }
    }
}
