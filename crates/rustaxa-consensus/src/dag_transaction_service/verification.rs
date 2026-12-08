//! Binds the authorization, transaction lookup and gas reports to the verifier cursor.

use super::*;
use std::time::{Duration, Instant};

type SignatureObserver<'a> = &'a mut dyn FnMut(Instant, Duration, bool);

/// Ordered transaction views prepared for retained C++ materialization.
#[derive(Clone, Debug)]
pub struct DagVerifyBlockTransactionPreparation {
    /// Exact native verifier cursor identity.
    pub cursor_id: u64,
    /// Proposal period used for finalized sender nonce facts.
    pub proposal_period: u64,
    /// Canonical transaction views in block order.
    pub transactions: Vec<TransactionServiceTransactionView>,
}

/// Cursor-bound completion facts after retained C++ transaction materialization.
#[derive(Clone, Debug)]
pub struct DagVerifyBlockTransactionCompletionReport {
    /// Cursor returned by the matching preparation.
    pub cursor_id: u64,
    /// Proposal period returned by the matching preparation.
    pub proposal_period: u64,
    /// Exact-period sender account facts for finalized storage transactions.
    pub account_nonce_facts: Vec<TransactionServiceAccountNonceFact>,
}

/// FinalChain authorization request prepared without retaining a native guard.
#[derive(Clone)]
pub(super) struct DagVerifyBlockAuthorizationRequest {
    pub(super) snapshot: DagVerifyBlockAuthorizationSnapshot,
    /// Proposal period queried at the retained FinalChain boundary.
    pub(super) proposal_period: u64,
    /// Recovered DAG block sender queried for DPoS and VRF facts.
    pub(super) sender: H160,
}

/// Authorization preparation either requests external facts or returns a status step.
enum DagVerifyBlockAuthorizationRequestOrStep {
    Request(DagVerifyBlockAuthorizationRequest),
    Step(DagVerifyBlockSessionStep),
}

/// Proof-bearing facts supplied by the retained C++ verifier adapter.
#[derive(Clone, Debug)]
pub struct DagVerifyBlockVdfRequest {
    /// Exact verifier cursor identity.
    pub cursor_id: u64,
    /// Canonical signed DAG block RLP.
    pub block_rlp: Vec<u8>,
    /// Candidate DAG level.
    pub block_level: u64,
    /// Proposal-period block hash used by VDF sortition.
    pub proposal_period_hash: H256,
}

impl DagTransactionService {
    pub(crate) fn matches_verify_gas_cursor(
        &self,
        cursor_id: u64,
        block_hash: H256,
        proposal_period: u64,
    ) -> Result<bool> {
        let dag = self.dag.lock()?;
        Ok(dag.verify_block_session.as_ref().is_some_and(|session| {
            session.cursor_id == cursor_id
                && session.fingerprint == block_hash.0
                && session.proposal_period == proposal_period
                && matches!(
                    session.action,
                    crate::dag::service::DagVerifyBlockSessionAction::Gas
                )
        }))
    }

    pub(crate) fn abort_block_verification(&self, cursor_id: u64, block_hash: H256) -> Result<()> {
        let mut dag = self.dag.lock()?;
        if dag.verify_block_session.as_ref().is_some_and(|session| {
            session.cursor_id == cursor_id && session.fingerprint == block_hash.0
        }) {
            dag.verify_block_session = None;
        }
        Ok(())
    }

    /// Opens a native DAG verification cursor from canonical block facts.
    ///
    /// Storage-backed prechecks and cursor replacement are completed while the
    /// DAG owner is locked. No CXX carrier or external executor participates.
    pub fn begin_verify_block_session(&self, input: DagVerifyBlockSessionInput) -> Result<()> {
        self.dag.lock()?.begin_verify_block_session(input)
    }

    /// Returns the current native verifier instruction without advancing it.
    pub fn next_verify_block_session(&self) -> Result<DagVerifyBlockSessionStep> {
        Ok(self.dag.lock()?.verify_block_session_next())
    }

    /// Resolves the active transaction query from native queue, sidecar, and storage state.
    ///
    /// Locks are acquired DAG then transaction. The cursor does not advance;
    /// C++ may materialize the returned canonical payloads before reporting
    /// exact-period account facts.
    pub fn prepare_verify_block_transactions(
        &self,
    ) -> Result<DagVerifyBlockTransactionPreparation> {
        let (dag, transaction) = self.lock_dag_and_transaction()?;
        let query = dag.verify_block_transaction_query()?;
        let requests = query
            .hashes
            .iter()
            .enumerate()
            .map(
                |(input_index, hash)| TransactionServiceTransactionViewRequest {
                    input_index: input_index as u64,
                    hash: hash.to_fixed_bytes(),
                },
            )
            .collect();
        let plan = transaction.lookup_transaction_views(requests, query.hashes.len() as u64)?;
        Ok(DagVerifyBlockTransactionPreparation {
            cursor_id: query.cursor_id,
            proposal_period: query.proposal_period,
            transactions: plan.views,
        })
    }

    /// Revalidates a prepared transaction query and advances only when every view remains usable.
    ///
    /// Finalized storage payloads require explicit sender facts. Identity,
    /// lookup, or fact errors leave the active cursor unchanged for retry.
    pub fn complete_verify_block_transactions(
        &self,
        report: DagVerifyBlockTransactionCompletionReport,
    ) -> Result<DagVerifyBlockSessionStep> {
        let (mut dag, transaction) = self.lock_dag_and_transaction()?;
        let query = dag.verify_block_session_validate_transaction_completion(
            report.cursor_id,
            report.proposal_period,
        )?;
        let requests = query
            .hashes
            .iter()
            .enumerate()
            .map(
                |(input_index, hash)| TransactionServiceTransactionViewRequest {
                    input_index: input_index as u64,
                    hash: hash.to_fixed_bytes(),
                },
            )
            .collect();
        let plan = transaction.lookup_proposal_transaction_views_requiring_account_nonce_facts(
            query.proposal_period,
            requests,
            report.account_nonce_facts,
            query.hashes.len() as u64,
        )?;
        let all_resolved = plan.complete
            && plan.views.len() == query.hashes.len()
            && plan
                .views
                .iter()
                .all(|view| view.found && !view.old_finalized);
        let resolved_transactions = if all_resolved {
            query.expected_transactions
        } else {
            0
        };
        Ok(dag.verify_block_session_apply_transaction_resolution(resolved_transactions))
    }

    /// Composes the active verifier cursor with native FinalChain DPoS facts.
    ///
    /// DAG state is snapshotted and released before canonical block decoding,
    /// sender recovery, and the historical FinalChain query. The task then
    /// reacquires the DAG lock and advances only the exact cursor generation
    /// and fingerprint. Decode, recovery, or FinalChain failures remove only
    /// the still-matching cursor; a stale replacement remains untouched.
    pub fn report_verify_block_authorization_with_final_chain(
        &self,
        final_chain: &FinalChain,
    ) -> Result<DagVerifyBlockSessionStep> {
        self.verify_block_authorization_and_sender(final_chain)
            .map(|(step, _)| step)
    }

    pub(crate) fn verify_block_authorization_and_sender(
        &self,
        final_chain: &FinalChain,
    ) -> Result<(DagVerifyBlockSessionStep, Option<H160>)> {
        self.verify_block_authorization_and_sender_observed(final_chain, None)
    }

    pub(crate) fn verify_block_authorization_and_sender_observed(
        &self,
        final_chain: &FinalChain,
        observe_signature: Option<SignatureObserver<'_>>,
    ) -> Result<(DagVerifyBlockSessionStep, Option<H160>)> {
        self.verify_block_authorization_with_hook(final_chain, || {}, observe_signature)
    }

    #[cfg(test)]
    pub(super) fn report_verify_block_authorization_with_final_chain_hook(
        &self,
        final_chain: &FinalChain,
        between_query_and_apply: impl FnOnce(),
    ) -> Result<DagVerifyBlockSessionStep> {
        self.verify_block_authorization_with_hook(final_chain, between_query_and_apply, None)
            .map(|(step, _)| step)
    }

    fn verify_block_authorization_with_hook(
        &self,
        final_chain: &FinalChain,
        between_query_and_apply: impl FnOnce(),
        observe_signature: Option<SignatureObserver<'_>>,
    ) -> Result<(DagVerifyBlockSessionStep, Option<H160>)> {
        let request = match self.prepare_verify_block_authorization(observe_signature)? {
            DagVerifyBlockAuthorizationRequestOrStep::Request(request) => request,
            DagVerifyBlockAuthorizationRequestOrStep::Step(step) => return Ok((step, None)),
        };
        let facts = match final_chain
            .dag_dpos_authorization_facts(request.proposal_period.into(), request.sender.0)
        {
            Ok(facts) => facts,
            Err(error) => {
                self.abort_verify_block_authorization(&request)?;
                return Err(error);
            }
        };
        between_query_and_apply();
        let step = self.complete_verify_block_authorization(&request, facts)?;
        Ok((step, Some(request.sender)))
    }

    /// Prepares an unlocked FinalChain authorization query for the exact cursor.
    ///
    /// Sender decoding and recovery happen after releasing the DAG lock. A
    /// decode or recovery failure removes only the unchanged owning cursor.
    fn prepare_verify_block_authorization(
        &self,
        observe_signature: Option<SignatureObserver<'_>>,
    ) -> Result<DagVerifyBlockAuthorizationRequestOrStep> {
        let snapshot = {
            let mut dag = self.dag.lock()?;
            match dag.prepare_verify_block_authorization() {
                DagVerifyBlockAuthorizationPreparation::Snapshot(snapshot) => snapshot,
                DagVerifyBlockAuthorizationPreparation::Step(step) => {
                    return Ok(DagVerifyBlockAuthorizationRequestOrStep::Step(step));
                }
            }
        };
        let sender = match rustaxa_types::dag::DagBlock::try_from(
            rustaxa_types::codec::rlp::dag::DagBlockRlp::new(&snapshot.block_rlp),
        )
        .context("DAG_VERIFY_SESSION_AUTHORIZATION_BLOCK_DECODE")
        .and_then(|block| {
            let started = observe_signature.is_some().then(Instant::now);
            let recovery = block.recover_sender();
            if let Some((observe, started)) = observe_signature.zip(started) {
                observe(started, started.elapsed(), recovery.is_some());
            }
            recovery.context("DAG_VERIFY_SESSION_AUTHORIZATION_SENDER_RECOVERY")
        }) {
            Ok(sender) => H160::from(sender.0),
            Err(error) => {
                self.dag
                    .lock()?
                    .cleanup_verify_block_authorization(&snapshot);
                return Err(error);
            }
        };
        Ok(DagVerifyBlockAuthorizationRequestOrStep::Request(
            DagVerifyBlockAuthorizationRequest {
                proposal_period: snapshot.proposal_period,
                sender,
                snapshot,
            },
        ))
    }

    /// Applies authorization facts to the exact prepared cursor.
    pub(super) fn complete_verify_block_authorization(
        &self,
        request: &DagVerifyBlockAuthorizationRequest,
        facts: DagDposAuthorizationFacts,
    ) -> Result<DagVerifyBlockSessionStep> {
        self.dag
            .lock()?
            .apply_verify_block_authorization(&request.snapshot, facts)
    }

    /// Removes only the unchanged cursor that owned a failed authorization query.
    fn abort_verify_block_authorization(
        &self,
        request: &DagVerifyBlockAuthorizationRequest,
    ) -> Result<bool> {
        Ok(self
            .dag
            .lock()?
            .cleanup_verify_block_authorization(&request.snapshot))
    }
}
