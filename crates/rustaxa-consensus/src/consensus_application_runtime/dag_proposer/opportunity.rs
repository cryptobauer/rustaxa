//! Limits extra DAG work to the remaining Filter wait.

use super::*;

pub(in super::super) fn verify_proof(
    step: &crate::dag_service::DagProposerSessionStep,
    vrf_public_key: &[u8; 32],
    vdf_rlp: &[u8],
) -> Result<()> {
    use rustaxa_vdf::sortition::{
        LEGACY_SORTITION_STATUS_VALID, decode_legacy_vdf_sortition,
        verify_decoded_legacy_vdf_sortition,
    };
    let proof = decode_legacy_vdf_sortition(vdf_rlp)?;
    ensure!(
        proof.vrf_proof.as_slice() == step.vrf_proof.as_slice()
            && proof.difficulty == step.vdf_difficulty,
        "PRODUCTION_DAG_VDF_RESULT_MISMATCH"
    );
    let verified = verify_decoded_legacy_vdf_sortition(
        step.sortition_params.into(),
        vrf_public_key,
        &proof,
        &step.vrf_input,
        &step.vdf_message,
        step.vote_count,
        step.max_vote_count,
    )?;
    ensure!(
        verified.status == LEGACY_SORTITION_STATUS_VALID,
        "PRODUCTION_DAG_VDF_VERIFICATION_FAILED: {}",
        verified.status
    );
    Ok(())
}

use crate::pbft_manager::PbftManagerRuntimeSnapshot;

#[derive(Clone, Copy)]
pub(in super::super) struct FilterOpportunity {
    pub(in super::super) period: u64,
    pub(in super::super) round: u64,
    pub(in super::super) deadline_ms: u64,
    pub(in super::super) cutoff_ms: u64,
}

impl FilterOpportunity {
    pub(in super::super) fn matches(self, snapshot: &PbftManagerRuntimeSnapshot) -> bool {
        snapshot.state == PbftManagerRuntimeStateCode::Filter
            && snapshot.period == self.period
            && snapshot.round == self.round
            && snapshot.next_step_time_ms == self.deadline_ms
    }

    pub(super) fn check(
        self,
        generation: u64,
        process: &impl ConsensusProcessPort,
        pbft: &PbftService,
    ) -> Result<u64> {
        if process.stop_requested(generation)
            || !self.matches(&pbft.manager_snapshot())
            || pbft
                .network_service()
                .pbft_sync_status(process.now_millis())?
                .active
        {
            return Err(DagProposerStale.into());
        }
        let remaining = self.cutoff_ms.saturating_sub(process.now_millis());
        if remaining == 0 {
            return Err(DagProposerStale.into());
        }
        Ok(remaining)
    }
}

impl ConsensusApplicationRuntime {
    pub(super) fn wait_for_dag_proof(
        &self,
        generation: u64,
        process: &impl ConsensusProcessPort,
        delay_ms: u64,
        ready: Option<&AtomicBool>,
    ) -> Result<Option<u64>> {
        match self.wait_with(generation, delay_ms, None, |request| match ready {
            Some(flag) => process.wait_for_proof(request, flag),
            None => process.wait(request),
        })? {
            RuntimeWaitOutcome::Elapsed(resumed) => Ok(resumed),
            RuntimeWaitOutcome::Stopped | RuntimeWaitOutcome::StaleWork => {
                Err(DagProposerStale.into())
            }
        }
    }
}
