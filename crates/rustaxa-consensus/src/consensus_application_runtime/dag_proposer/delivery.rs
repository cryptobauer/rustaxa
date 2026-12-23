//! Check the current owner and period before each effect of a committed DAG block.

use super::*;

impl ConsensusApplicationRuntime {
    fn dag_delivery_scope(
        &self,
        generation: u64,
        committed_period: u64,
        services: &ConsensusRuntimeServices<'_>,
        process: &impl ConsensusProcessPort,
    ) -> Result<Option<ApplicationOperationScope<'_>>> {
        let scope = self.composition.callback()?;
        if scope.generation().is_some()
            && (!self.running.load(Ordering::Acquire)
                || self.generation.load(Ordering::Acquire) != generation
                || process.stop_requested(generation)
                || services.final_chain.last_block_number()? != committed_period
                || committed_period.checked_add(1) != Some(services.pbft.manager_snapshot().period)
                || services
                    .pbft
                    .network_service()
                    .pbft_sync_status(process.now_millis())?
                    .active)
        {
            return Ok(None);
        }
        Ok(Some(scope))
    }
}

pub(super) struct DagDelivery {
    pub(super) signed: crate::dag::DagProposerSignedBlockIntent,
    pub(super) generation: u64,
    pub(super) committed_period: u64,
    pub(super) emit_verified: bool,
    pub(super) gossip: bool,
}

impl DagDelivery {
    pub(super) fn deliver(
        self,
        runtime: &ConsensusApplicationRuntime,
        publication: ApplicationOperationScope<'_>,
        services: &ConsensusRuntimeServices<'_>,
        process: &impl ConsensusProcessPort,
        observer: &impl ConsensusObserverPort,
        transport: &impl ConsensusTransportPort,
    ) -> Result<()> {
        let Self {
            signed,
            generation,
            committed_period,
            emit_verified,
            gossip,
        } = self;
        let issue = || runtime.next_effect_in_scope(generation);
        let mut delivery = publication.bind_committed_dag(
            signed,
            emit_verified.then(issue).transpose()?,
            gossip.then(issue).transpose()?,
        )?;
        drop(publication);
        let current =
            || runtime.dag_delivery_scope(generation, committed_period, services, process);
        #[cfg(test)]
        delivery_seam::run(0);
        if let Some(request) = delivery.take_observation() {
            let Some(scope) = current()? else {
                return Ok(());
            };
            if !delivery.is_current(&scope)? {
                return Ok(());
            }
            if let Ok(report) = observer.observe(&request) {
                runtime.validate_report_in_scope(request.effect_id, report.effect_id)?;
            }
        }
        if delivery.has_gossip() {
            #[cfg(test)]
            delivery_seam::run(1);
            let Some(scope) = current()? else {
                return Ok(());
            };
            if let Some(owner) = scope.generation() {
                let status = transport.transport_status();
                if !status.available || status.packet_queue_over_limit {
                    return Ok(());
                }
                let next = delivery.open(&scope)?;
                drop(scope);
                runtime.send_proposal_packet(
                    next,
                    owner,
                    services.pbft,
                    transport,
                    false,
                    || Ok(false),
                )?;
            } else {
                let request = delivery.historical_request()?;
                if let Ok(report) = transport.gossip_dag_block(&request) {
                    runtime.validate_report_in_scope(request.effect_id, report.effect_id)?;
                }
            }
        }
        Ok(())
    }
}
