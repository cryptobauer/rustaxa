//! Performs startup hydration, pillar recovery reads, and required vote effects.

use super::*;

impl ConsensusApplicationRuntime {
    pub(super) fn prepare_runtime_startup<P, S, T, E, O>(
        &self,
        generation: u64,
        services: &ConsensusRuntimeServices<'_>,
        process: &P,
        ports: &FinalizationPorts<'_, S, T, E, O>,
    ) -> Result<bool>
    where
        P: ConsensusProcessPort,
        S: ConsensusSigningPort,
        T: ConsensusTransportPort,
        E: ConsensusExecutionPort,
        O: ConsensusObserverPort,
    {
        let &ConsensusRuntimeServices {
            pbft,
            dag: dag_transaction,
            final_chain,
        } = services;
        let &FinalizationPorts {
            signer,
            transport,
            evm,
            observer,
        } = ports;
        if {
            let __scope_arg_0_0 = generation;
            let _operation = self.composition.callback()?;
            process.stop_requested(__scope_arg_0_0)
        } {
            return Ok(false);
        }
        if !{
            let _operation = self.composition.callback()?;
            pbft.is_ready()
        } {
            self.composition
                .require_execution_plan("startup pillar and replay preparation")?;
            let signing_addresses: Vec<_> = self
                .signing_identities
                .iter()
                .map(|identity| identity.address)
                .collect();
            let startup =
                prepare_consensus_startup(pbft, dag_transaction, final_chain, &signing_addresses)?;
            for request in startup.finalizations.iter().cloned() {
                let report = self.execute_final_chain_task(pbft, final_chain, request, evm)?;
                ensure!(
                    report.error_code.is_empty(),
                    "CONSENSUS_RUNTIME_STARTUP_FINALIZATION_FAILED: {}",
                    report.error_code
                );
                self.observe_finalized_block(generation, &report, observer);
            }
            ensure!(
                {
                    let __scope_arg_0_0 = final_chain;
                    let _operation = self.composition.mutation()?;
                    pbft.finalization_ready(__scope_arg_0_0)
                }?,
                "CONSENSUS_STARTUP_FINALIZATION_NOT_READY"
            );
            hydrate_recently_finalized_transactions(&startup, dag_transaction)?;
            if let Some(persisted) = &startup.persisted_pillar_vote {
                loop {
                    if {
                        let __scope_arg_0_0 = generation;
                        let _operation = self.composition.callback()?;
                        process.stop_requested(__scope_arg_0_0)
                    } {
                        return Ok(false);
                    }
                    let effect_id = self.next_effect(generation)?;
                    let report = self.load_pillar_anchor_state(
                        effect_id,
                        persisted.dpos_period,
                        persisted.dpos_period,
                        vec![persisted.voter],
                        final_chain,
                        evm,
                    );
                    let facts = startup_persisted_pillar_vote_report(report)?;
                    match facts {
                        StartupPersistedPillarVoteFacts::Ready {
                            validator_vote_count,
                            total_eligible_vote_count,
                        } => {
                            apply_startup_persisted_pillar_vote(
                                persisted,
                                validator_vote_count,
                                total_eligible_vote_count,
                                pbft,
                            )?;
                            break;
                        }
                        StartupPersistedPillarVoteFacts::Retry => {
                            if self.wait_for(generation, self.polling_interval_ms, process, None)?
                                == RuntimeWaitOutcome::Stopped
                            {
                                return Ok(false);
                            }
                        }
                    }
                }
            }
            if let Some(period) = startup.pillar_anchor_state_period {
                let effect_id = self.next_effect(generation)?;
                let signer_addresses = self
                    .signing_identities
                    .iter()
                    .map(|identity| identity.address)
                    .collect();
                let report = self.load_pillar_anchor_state(
                    effect_id,
                    period,
                    startup.current_period,
                    signer_addresses,
                    final_chain,
                    evm,
                )?;
                ensure!(
                    report.succeeded,
                    "CONSENSUS_RUNTIME_PILLAR_ANCHOR_STATE_FAILED: {}",
                    report.error_code
                );
                let identities: Vec<_> = self
                    .signing_identities
                    .iter()
                    .map(|identity| (identity.wallet_index, identity.address))
                    .collect();
                let drafts =
                    apply_startup_pillar_anchor_state(&startup, &report, pbft, &identities)?;
                for draft in drafts {
                    let signature = self.sign_digest(
                        generation,
                        draft.wallet_index,
                        draft.digest.into(),
                        signer,
                    )?;
                    let vote_rlp = apply_startup_pillar_vote(&draft, &signature, pbft)?;
                    let effect_id = self.next_effect(generation)?;
                    let report = {
                        let __scope_arg_0_0 = &GossipPillarVoteRequest {
                            effect_id,
                            pillar_vote_rlp: vote_rlp,
                            rebroadcast: false,
                        };
                        self.composition
                            .callback()
                            .and_then(|_operation| transport.gossip_pillar_vote(__scope_arg_0_0))
                    }?;
                    self.validate_report(effect_id, report.effect_id)?;
                    ensure!(
                        report.succeeded,
                        "CONSENSUS_RUNTIME_STARTUP_PILLAR_GOSSIP_FAILED: {}",
                        report.error_code
                    );
                }
            }
            complete_consensus_startup(pbft)?;
        }

        Ok(true)
    }
}
