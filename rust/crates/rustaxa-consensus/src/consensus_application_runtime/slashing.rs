//! Selects slashing submitters and drives the retained slashing effects.

use super::*;

pub(super) struct RuntimeSyncedLeaves<'a, P, S, T> {
    pub(super) runtime: &'a ConsensusApplicationRuntime,
    pub(super) generation: u64,
    pub(super) pbft: &'a PbftService,
    pub(super) final_chain: &'a FinalChain,
    pub(super) process: &'a P,
    pub(super) signer: &'a S,
    pub(super) transport: &'a T,
}

impl<P, S, T> PbftProcessSyncedLeaves for RuntimeSyncedLeaves<'_, P, S, T>
where
    P: ConsensusProcessPort,
    S: ConsensusSigningPort,
    T: ConsensusTransportPort,
{
    fn wait_for_finalization(&self) -> Result<()> {
        while !{
            let __scope_arg_0_0 = self.final_chain;
            let _operation = self.runtime.composition.mutation()?;
            self.pbft.finalization_ready(__scope_arg_0_0)
        }? {
            match self.runtime.wait_for(
                self.generation,
                self.runtime.polling_interval_ms,
                self.process,
                None,
            )? {
                RuntimeWaitOutcome::Elapsed(_) => {}
                RuntimeWaitOutcome::Stopped => {
                    bail!("CONSENSUS_RUNTIME_STOPPED_DURING_FINALIZATION_WAIT")
                }
                RuntimeWaitOutcome::StaleWork => {
                    bail!("CONSENSUS_RUNTIME_FINALIZATION_WAIT_SOURCE_CHANGED")
                }
            }
        }
        Ok(())
    }

    fn report_malicious_peer(&self, peer_id: [u8; 64], sync_generation: u64) -> Result<()> {
        let id = self.runtime.next_effect(self.generation)?;
        let report = {
            let __scope_arg_0_0 = &ReportMaliciousPeerRequest {
                effect_id: id,
                peer_id,
                sync_generation,
                evidence_rlp: Vec::new(),
            };
            self.runtime
                .composition
                .callback()
                .and_then(|_operation| self.transport.report_malicious_peer(__scope_arg_0_0))
        }?;
        self.runtime.validate_report(id, report.effect_id)?;
        ensure!(
            report.succeeded,
            "CONSENSUS_RUNTIME_MALICIOUS_PEER_REPORT_FAILED: {}",
            report.error_code
        );
        Ok(())
    }

    fn sign_digest(&self, wallet_index: usize, digest: [u8; 32]) -> Result<Vec<u8>> {
        self.runtime
            .sign_digest(self.generation, wallet_index as u64, digest, self.signer)
    }
}

impl ConsensusApplicationRuntime {
    pub(crate) fn slashing_submitters(
        &self,
        final_chain: &FinalChain,
    ) -> Result<Vec<crate::SlashingSubmitterIdentity>> {
        let addresses = self
            .signing_identities
            .iter()
            .map(|identity| identity.address)
            .collect::<Vec<_>>();
        let report = self.load_account_facts(addresses, final_chain)?;
        Ok(self
            .signing_identities
            .iter()
            .zip(report.accounts)
            .map(|(identity, account)| crate::SlashingSubmitterIdentity {
                wallet_index: identity.wallet_index as usize,
                address: identity.address,
                nonce: if account.found {
                    ethereum_types::U256::from_big_endian(&account.nonce)
                } else {
                    ethereum_types::U256::zero()
                },
                balance: if account.found {
                    ethereum_types::U256::from_big_endian(&account.balance)
                } else {
                    ethereum_types::U256::zero()
                },
            })
            .collect())
    }

    pub(super) fn execute_slashing_effect<P, S, T>(
        &self,
        generation: u64,
        effect: &crate::SlashingTransactionEffect,
        services: ConsensusRuntimeServices<'_>,
        ports: SlashingPorts<'_, P, S, T>,
        submitters: &[crate::SlashingSubmitterIdentity],
    ) -> Result<()>
    where
        P: ConsensusProcessPort,
        S: ConsensusSigningPort,
        T: ConsensusTransportPort,
    {
        self.composition
            .require_execution_plan("split slashing signing and submission")?;
        let ConsensusRuntimeServices {
            pbft,
            dag,
            final_chain,
        } = services;
        let SlashingPorts {
            process,
            signer,
            transport,
        } = ports;

        let leaves = RuntimeSyncedLeaves {
            runtime: self,
            generation,
            pbft,
            final_chain,
            process,
            signer,
            transport,
        };
        let inserted = {
            let __scope_arg_0_4 = &leaves;
            let __scope_arg_0_3 = submitters;
            let __scope_arg_0_2 = final_chain;
            let __scope_arg_0_1 = dag;
            let __scope_arg_0_0 = effect;
            let _operation = self.composition.mutation()?;
            pbft.submit_synced_slashing_transaction(
                __scope_arg_0_0,
                __scope_arg_0_1,
                __scope_arg_0_2,
                __scope_arg_0_3,
                __scope_arg_0_4,
                || Ok(()),
            )
        }?;
        let report = {
            let __scope_arg_0_1 = inserted;
            let __scope_arg_0_0 = effect.proof_hash;
            let _operation = self.composition.mutation()?;
            pbft.report_verified_vote_slashing_transaction_submission(
                __scope_arg_0_0,
                __scope_arg_0_1,
            )
        }?;
        ensure!(
            report.submitted == inserted,
            "CONSENSUS_RUNTIME_SLASHING_REPORT_MISMATCH"
        );
        Ok(())
    }
}
