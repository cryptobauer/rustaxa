//! Issues and checks wait, signing, VRF, and vote transport effects.

use super::*;

impl ConsensusApplicationRuntime {
    pub(super) fn stop_requested<P: ConsensusProcessPort>(
        &self,
        generation: u64,
        process: &P,
    ) -> Result<bool> {
        let _operation = self.composition.callback()?;
        Ok(process.stop_requested(generation))
    }

    pub(super) fn wait_for<P: ConsensusProcessPort>(
        &self,
        generation: u64,
        delay_ms: u64,
        process: &P,
        prepared_generation: Option<u64>,
    ) -> Result<RuntimeWaitOutcome> {
        self.wait_with(generation, delay_ms, prepared_generation, |request| {
            process.wait(request)
        })
    }

    pub(super) fn wait_with(
        &self,
        generation: u64,
        delay_ms: u64,
        prepared_generation: Option<u64>,
        wait: impl FnOnce(&ConsensusWaitRequest) -> Result<ConsensusWaitReport>,
    ) -> Result<RuntimeWaitOutcome> {
        let ApplicationComposition::Production(source) = &self.composition else {
            let id = self.next_effect(generation)?;
            let report = wait(&ConsensusWaitRequest {
                effect_id: id,
                delay_ms,
            })?;
            self.validate_report(id, report.effect_id)?;
            return Ok(report.outcome.into());
        };
        let (request, expected_generation) = {
            let operation = source.mutation()?;
            if prepared_generation
                .is_some_and(|expected| expected.checked_add(1) != Some(operation.generation()))
            {
                return Ok(RuntimeWaitOutcome::StaleWork);
            }
            let id = self.next_effect(generation)?;
            (
                ConsensusWaitRequest {
                    effect_id: id,
                    delay_ms,
                },
                operation.generation(),
            )
        };
        let fence = source.wait_callback()?;
        if prepared_generation.is_some() && fence.generation() != expected_generation {
            return Ok(RuntimeWaitOutcome::StaleWork);
        }
        let result = wait(&request);
        drop(fence);
        let report = result?;
        let resumed = source.mutation()?;
        ensure!(
            self.running.load(Ordering::Acquire)
                && self.generation.load(Ordering::Acquire) == generation,
            "PRODUCTION_WAIT_RUNTIME_SESSION_CHANGED"
        );
        self.validate_report(request.effect_id, report.effect_id)?;
        if report.outcome == ConsensusWaitOutcome::Stopped {
            return Ok(RuntimeWaitOutcome::Stopped);
        }
        let resumed_generation = expected_generation
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("PRODUCTION_WAIT_GENERATION_EXHAUSTED"))?;
        if prepared_generation.is_some() && resumed.generation() != resumed_generation {
            return Ok(RuntimeWaitOutcome::StaleWork);
        }
        Ok(RuntimeWaitOutcome::Elapsed(Some(resumed.generation())))
    }

    pub(super) fn sign_digest<S: ConsensusSigningPort>(
        &self,
        generation: u64,
        wallet_index: u64,
        digest: [u8; 32],
        signer: &S,
    ) -> Result<Vec<u8>> {
        self.composition
            .require_execution_plan("private signing plan")?;
        ensure!(
            self.signing_identities
                .get(wallet_index as usize)
                .is_some_and(|identity| identity.wallet_index == wallet_index),
            "CONSENSUS_RUNTIME_SIGNER_UNKNOWN"
        );
        let id = self.next_effect(generation)?;
        let report = {
            let request = &ConsensusSignRequest {
                effect_id: id,
                wallet_index,
                digest,
            };
            self.composition
                .callback()
                .and_then(|_operation| signer.sign_digest(request))
        }?;
        self.validate_report(id, report.effect_id)?;
        Self::checked_signature(report)
    }

    pub(super) fn checked_signature(report: ConsensusSignReport) -> Result<Vec<u8>> {
        ensure!(
            report.succeeded,
            "CONSENSUS_RUNTIME_SIGN_FAILED: {}",
            report.error_code
        );
        ensure!(
            !report.signature.is_empty(),
            "CONSENSUS_RUNTIME_EMPTY_SIGNATURE"
        );
        Ok(report.signature)
    }

    pub(super) fn prove_vrf<S: ConsensusSigningPort>(
        &self,
        generation: u64,
        wallet_index: u64,
        message: Vec<u8>,
        signer: &S,
    ) -> Result<Vec<u8>> {
        let id = self.next_effect(generation)?;
        let report = {
            let request = &ConsensusVrfRequest {
                effect_id: id,
                wallet_index,
                message,
            };
            self.composition
                .callback()
                .and_then(|_operation| signer.prove_vrf(request))
        }?;
        self.validate_report(id, report.effect_id)?;
        Self::checked_vrf_report(report)
    }

    pub(super) fn checked_vrf_report(report: ConsensusVrfReport) -> Result<Vec<u8>> {
        ensure!(
            report.succeeded,
            "CONSENSUS_RUNTIME_VRF_FAILED: {}",
            report.error_code
        );
        ensure!(
            !report.proof.is_empty(),
            "CONSENSUS_RUNTIME_EMPTY_VRF_PROOF"
        );
        Ok(report.proof)
    }

    pub(super) fn gossip_vote<T: ConsensusTransportPort>(
        &self,
        generation: u64,
        vote_rlp: Vec<u8>,
        proposed_block_rlp: Vec<u8>,
        rebroadcast: bool,
        transport: &T,
    ) -> Result<ConsensusTransportReport> {
        let id = self.next_effect(generation)?;
        let report = {
            let request = &GossipVoteRequest {
                effect_id: id,
                vote_rlp,
                proposed_block_rlp,
                rebroadcast,
            };
            self.composition
                .callback()
                .and_then(|_operation| transport.gossip_vote(request))
        }?;
        self.validate_report(id, report.effect_id)?;
        Ok(report)
    }
}
