//! Publishes best-effort observations for finalized blocks and pillar state.

use super::*;

impl ConsensusApplicationRuntime {
    pub(super) fn observe_finalized_pillar<O: ConsensusObserverPort>(
        &self,
        generation: u64,
        observation: Option<&PbftApplicationPillarObservation>,
        observer: &O,
    ) {
        let Some(observation) = observation else {
            return;
        };
        let Ok(effect_id) = self.next_effect(generation) else {
            return;
        };
        if let Ok(report) = {
            let __scope_arg_0_0 = &ConsensusObservationRequest {
                effect_id,
                kind: CONSENSUS_OBSERVATION_KIND_PILLAR_BLOCK,
                period: 0,
                hash: observation.block_hash,
                canonical_rlp: observation.block_data_rlp.clone(),
            };
            self.composition
                .callback()
                .and_then(|_operation| observer.observe(__scope_arg_0_0))
        } {
            let _ = self.validate_report(effect_id, report.effect_id);
        }
    }

    /// Publishes an already-durable FinalChain block identity. Consumers load
    /// public block/transaction/receipt data through `ConsensusQueryApi`.
    pub(super) fn observe_finalized_block<O: ConsensusObserverPort>(
        &self,
        generation: u64,
        report: &crate::FinalChainApplicationExecutionReport,
        observer: &O,
    ) {
        self.observe_finalized_block_identity(
            generation,
            report.period.as_u64(),
            report.block_hash,
            observer,
        );
    }

    pub(super) fn observe_finalized_block_identity<O: ConsensusObserverPort>(
        &self,
        generation: u64,
        period: u64,
        block_hash: [u8; 32],
        observer: &O,
    ) {
        let Ok(effect_id) = self.next_effect(generation) else {
            return;
        };
        if let Ok(ack) = {
            let __scope_arg_0_0 = &ConsensusObservationRequest {
                effect_id,
                kind: CONSENSUS_OBSERVATION_KIND_FINALIZED_BLOCK,
                period,
                hash: block_hash,
                canonical_rlp: Vec::new(),
            };
            self.composition
                .callback()
                .and_then(|_operation| observer.observe(__scope_arg_0_0))
        } {
            let _ = self.validate_report(effect_id, ack.effect_id);
        }
    }

    pub(super) fn observe_production_publication<O: ConsensusObserverPort>(
        &self,
        generation: u64,
        period: u64,
        pbft: &PbftService,
        final_chain: &FinalChain,
        observer: &O,
    ) {
        let durable = || -> Result<_> {
            let _operation = self.composition.callback()?;
            let hash = final_chain
                .block_hash(period.into())?
                .context("PRODUCTION_OBSERVATION_BLOCK_HASH_MISSING")?;
            let hash: [u8; 32] = hash.as_slice().try_into()?;
            Ok((
                hash,
                period
                    .checked_sub(1)
                    .and_then(|prior| pbft.finalized_pillar_observation(prior).ok().flatten()),
            ))
        };
        if let Ok((hash, pillar)) = durable() {
            self.observe_finalized_pillar(generation, pillar.as_ref(), observer);
            self.observe_finalized_block_identity(generation, period, hash, observer);
        }
    }
}
