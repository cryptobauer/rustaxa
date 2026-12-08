//! Records proposer outcomes and releases failed attempts.

use super::*;

impl ConsensusApplicationRuntime {
    pub(super) fn finish_dag_proposer_attempt(
        &self,
        dag: &DagTransactionService,
        session_id: u64,
        active_vdf_job: Option<u64>,
        active_add: Option<u64>,
        proposal_outcome: Option<DagProposalOutcome>,
        result: Result<bool>,
    ) -> Result<bool> {
        if let Some(outcome) = proposal_outcome {
            let stale = result
                .as_ref()
                .is_err_and(|error| error.is::<DagProposerStale>());
            dag.record_dag_proposal(if stale && outcome == DagProposalOutcome::Failed {
                DagProposalOutcome::Cancelled
            } else {
                outcome
            });
        }
        let Err(error) = result else {
            return result;
        };
        let vdf = active_vdf_job
            .map(|job_id| self.vdf_executor.cancel(job_id))
            .transpose();
        let cleanup = (|| {
            let _scope = self.composition.mutation()?;
            let add = active_add
                .map(|cursor_id| dag.abort_add_block(cursor_id))
                .transpose();
            let session = dag.abort_proposer_session(session_id);
            vdf?;
            add?;
            session?;
            Ok::<_, anyhow::Error>(())
        })();
        if let Err(cleanup_error) = cleanup {
            return Err(error.context(format!("CONSENSUS_DAG_PROPOSER_CLEANUP: {cleanup_error}")));
        }
        if error.is::<DagProposerStale>() {
            return Ok(false);
        }
        Err(error)
    }
}
