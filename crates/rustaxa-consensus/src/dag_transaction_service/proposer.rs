//! Binds the external FinalChain facts and reports to the active proposer session.

use super::*;

/// External FinalChain facts requested for one exact proposer cursor.
#[derive(Clone)]
struct DagProposerFinalChainRequest {
    pub(super) snapshot: DagProposerFinalChainFactsSnapshot,
    initially_loaded_params: crate::sortition::SortitionParams,
    /// Proposal period queried at the retained FinalChain boundary.
    pub(super) proposal_period: u64,
    /// Whether the native DAG observation resolved a proposal period.
    pub(super) proposal_period_found: bool,
    /// Proposer address queried for historical DPoS authorization.
    pub(super) proposer_address: [u8; 20],
}

/// Proposer preparation either requests unlocked FinalChain facts or returns a terminal step.
enum DagProposerFinalChainRequestOrStep {
    Request(DagProposerFinalChainRequest),
    Step(Box<DagProposerSessionStep>),
}

/// FinalChain facts returned across the retained external executor boundary.
#[derive(Clone)]
struct DagProposerFinalChainFacts {
    /// Latest finalized period observed by FinalChain.
    pub(super) last_finalized_period: u64,
    /// Historical proposer authorization and vote facts.
    authorization_facts: DagDposAuthorizationFacts,
}

impl DagTransactionService {
    /// Opens one proposer cursor from a single DAG-then-transaction observation.
    ///
    /// The session captures queue size and non-finalized transaction count
    /// while it holds both locks.
    pub fn begin_proposer_session(&self, input: DagProposerSessionBeginInput) -> Result<u64> {
        let (mut dag, transaction) = self.lock_dag_and_transaction()?;
        let (transaction_pool_size, non_finalized_transaction_count) =
            transaction.dag_proposer_transaction_pressure();
        dag.begin_proposer_session(
            input,
            DagProposerTransactionObservation {
                transaction_pool_size,
                non_finalized_transaction_count,
            },
        )
    }

    /// Returns the current instruction without advancing the session.
    pub fn next_proposer_session(&self, session_id: u64) -> Result<DagProposerSessionStep> {
        Ok(self.dag.lock()?.proposer_session_next(session_id))
    }

    pub(crate) fn active_proposer_pack_period(&self, session_id: u64) -> Result<Option<u64>> {
        Ok(self.dag.lock()?.active_proposer_pack_period(session_id))
    }

    /// Idempotently removes the exact DAG cursor and any paired packing cursor.
    pub fn abort_proposer_session(&self, session_id: u64) -> Result<bool> {
        self.abort_proposer_pack(session_id)
    }

    /// Composes one proposer cursor with native FinalChain authorization facts.
    ///
    /// The task snapshots DAG state and loads the initial historical sortition
    /// parameters before borrowing `final_chain`. No DAG, sortition, or
    /// transaction guard survives the FinalChain head or authorization reads.
    /// Completion reacquires DAG then sortition, revalidates the exact cursor
    /// and parameter snapshot, and advances only that cursor. A FinalChain or
    /// initial sortition failure removes only the still-matching cursor; a
    /// stale replacement or parameter drift is preserved for its owner.
    pub fn report_proposer_final_chain_facts_with_final_chain(
        &self,
        session_id: u64,
        final_chain: &FinalChain,
    ) -> Result<DagProposerSessionStep> {
        self.report_proposer_final_chain_facts_with_final_chain_hook(session_id, final_chain, || {})
    }

    /// Applies a host-key-custody VRF proof to one exact proposer cursor.
    pub fn report_proposer_vrf(
        &self,
        session_id: u64,
        report: DagProposerVrfReport,
    ) -> Result<DagProposerSessionStep> {
        self.dag.lock()?.report_proposer_vrf(session_id, report)
    }

    pub(super) fn report_proposer_final_chain_facts_with_final_chain_hook(
        &self,
        session_id: u64,
        final_chain: &FinalChain,
        between_query_and_apply: impl FnOnce(),
    ) -> Result<DagProposerSessionStep> {
        let request = match self.prepare_proposer_final_chain_facts(session_id)? {
            DagProposerFinalChainRequestOrStep::Request(request) => request,
            DagProposerFinalChainRequestOrStep::Step(step) => return Ok(*step),
        };
        let facts = (|| {
            let last_finalized_period = final_chain.last_block_number()?;
            let authorization_facts = if request.proposal_period_found {
                final_chain.dag_dpos_authorization_facts(
                    request.proposal_period.into(),
                    request.proposer_address,
                )?
            } else {
                DagDposAuthorizationFacts {
                    vrf_key: None,
                    vrf_key_found: false,
                    sender_eligible_vote_count: 0,
                    vdf_sortition_max_vote_count: 0,
                    eligibility_status: DAG_VERIFY_DPOS_STATUS_NOT_CHECKED,
                }
            };
            Ok::<_, anyhow::Error>(DagProposerFinalChainFacts {
                last_finalized_period,
                authorization_facts,
            })
        })();
        let facts = match facts {
            Ok(facts) => facts,
            Err(error) => {
                self.abort_proposer_final_chain_facts(&request)?;
                return Err(error);
            }
        };
        between_query_and_apply();
        self.complete_proposer_final_chain_facts(&request, facts)
    }

    /// Prepares an unlocked FinalChain query for an exact proposer cursor.
    ///
    /// DAG and sortition locks are acquired in separate intervals and both are
    /// released before the request is returned. Sortition lookup failure removes
    /// only the still-matching proposer cursor.
    fn prepare_proposer_final_chain_facts(
        &self,
        session_id: u64,
    ) -> Result<DagProposerFinalChainRequestOrStep> {
        let snapshot = {
            let mut dag = self.dag.lock()?;
            match dag.prepare_proposer_final_chain_facts(session_id) {
                DagProposerFinalChainFactsPreparation::Snapshot(snapshot) => snapshot,
                DagProposerFinalChainFactsPreparation::Step(step) => {
                    return Ok(DagProposerFinalChainRequestOrStep::Step(step));
                }
            }
        };
        let initially_loaded_params = match self.sortition.lock().and_then(|sortition| {
            sortition
                .params_for_period_from_storage(snapshot.proposal_period)
                .context("DAG_PROPOSER_SESSION_SORTITION_PARAMS_INITIAL_LOOKUP")
        }) {
            Ok(params) => params,
            Err(error) => {
                self.dag
                    .lock()?
                    .cleanup_proposer_final_chain_facts(&snapshot);
                return Err(error);
            }
        };
        Ok(DagProposerFinalChainRequestOrStep::Request(
            DagProposerFinalChainRequest {
                proposal_period: snapshot.proposal_period,
                proposal_period_found: snapshot.proposal_period_found,
                proposer_address: snapshot.proposer_address,
                snapshot,
                initially_loaded_params,
            },
        ))
    }

    /// Revalidates one prepared proposer cursor and applies unlocked FinalChain facts.
    fn complete_proposer_final_chain_facts(
        &self,
        request: &DagProposerFinalChainRequest,
        facts: DagProposerFinalChainFacts,
    ) -> Result<DagProposerSessionStep> {
        let mut dag = self.dag.lock()?;
        let sortition = match self.sortition.lock() {
            Ok(sortition) => sortition,
            Err(error) => {
                dag.cleanup_proposer_final_chain_facts(&request.snapshot);
                return Err(error);
            }
        };
        let revalidated_params = match sortition
            .params_for_period_from_storage(request.proposal_period)
            .context("DAG_PROPOSER_SESSION_SORTITION_PARAMS_REVALIDATION_LOOKUP")
        {
            Ok(params) => params,
            Err(error) => {
                dag.cleanup_proposer_final_chain_facts(&request.snapshot);
                return Err(error);
            }
        };
        dag.apply_proposer_final_chain_facts(
            &request.snapshot,
            facts.last_finalized_period,
            facts.authorization_facts,
            revalidated_params,
            request.initially_loaded_params,
        )
    }

    /// Removes only the unchanged cursor that owned a failed FinalChain request.
    fn abort_proposer_final_chain_facts(
        &self,
        request: &DagProposerFinalChainRequest,
    ) -> Result<bool> {
        Ok(self
            .dag
            .lock()?
            .cleanup_proposer_final_chain_facts(&request.snapshot))
    }

    /// Polls the active native VDF stage without retaining a guard across executor work.
    pub fn poll_proposer_vdf(&self, session_id: u64) -> Result<DagProposerSessionStep> {
        Ok(self.dag.lock()?.proposer_session_poll_vdf(session_id))
    }

    /// Applies an external VDF proof report to the exact native cursor.
    pub fn report_proposer_vdf_proof(
        &self,
        session_id: u64,
        report: DagProposerVdfProofReport,
    ) -> Result<DagProposerSessionStep> {
        self.dag
            .lock()?
            .report_proposer_vdf_proof(session_id, report)
    }

    /// The runtime holds the application mutation scope across these reads.
    /// Release the DAG lock during the historical FinalChain query.
    pub(crate) fn complete_verified_proof(
        &self,
        session_id: u64,
        launch: &DagProposerSessionStep,
        report: DagProposerVdfProofReport,
        final_chain: &FinalChain,
        address: [u8; 20],
        key: [u8; 32],
    ) -> Result<DagProposerSessionStep> {
        {
            let mut dag = self.dag.lock()?;
            if !report.proof_ok
                || launch.vdf_stale
                || launch.proposal_level != dag.state.max_level()
                || launch.proposal_level.checked_add(1)
                    != Some(dag.state.proposer_frontier_facts().propose_level)
            {
                return dag.report_proposer_vdf_proof(session_id, report);
            }
        }
        if final_chain.last_block_number()? != launch.last_finalized_period {
            let mut dag = self.dag.lock()?;
            if dag.proposer_sessions.contains_key(&session_id) {
                return Ok(dag.cancel_stale_proposal(session_id));
            }
            return dag.report_proposer_vdf_proof(session_id, report);
        }
        let authorization =
            final_chain.dag_dpos_authorization_facts(launch.proposal_period.into(), address)?;
        let mut dag = self.dag.lock()?;
        let Some(session) = dag.proposer_sessions.get(&session_id) else {
            return dag.report_proposer_vdf_proof(session_id, report);
        };
        if session.begin_input.proposer_address != address
            || session.begin_input.wallet_vrf_public_key != key
        {
            return Ok(dag.cancel_stale_proposal(session_id));
        }
        let sortition = self.sortition.lock()?;
        let params = sortition.params_for_period_from_storage(launch.proposal_period)?;
        let transactions = self.transaction.lock()?;
        if !transactions.transactions_are_proposable(&launch.selected_transaction_hashes) {
            return Ok(dag.cancel_stale_proposal(session_id));
        }
        let (transaction_pool_size, non_finalized_transaction_count) =
            transactions.dag_proposer_transaction_pressure();
        dag.complete_sibling_proof(
            session_id,
            launch,
            report.vdf_rlp,
            authorization,
            params,
            DagProposerTransactionObservation {
                transaction_pool_size,
                non_finalized_transaction_count,
            },
        )
    }

    /// Resumes one stale-proof cursor after the retained external sleep.
    pub fn resume_proposer_stale_proof(&self, session_id: u64) -> Result<DagProposerSessionStep> {
        self.dag.lock()?.resume_proposer_stale_proof(session_id)
    }

    /// Applies an external signing report to the exact native cursor.
    pub fn report_proposer_signing(
        &self,
        session_id: u64,
        report: DagProposerSigningReport,
    ) -> Result<DagProposerSessionStep> {
        self.dag.lock()?.report_proposer_signing(session_id, report)
    }

    /// Applies retained add-block executor facts and completes the native cursor.
    pub fn report_proposer_add_block(
        &self,
        session_id: u64,
        report: DagProposerAddBlockReport,
    ) -> Result<DagProposerSessionStep> {
        Ok(self
            .dag
            .lock()?
            .report_proposer_add_block(session_id, report))
    }
}
