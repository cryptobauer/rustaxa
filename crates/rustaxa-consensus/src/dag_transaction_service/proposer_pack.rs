//! Coordinates proposer packing and exact cursor cleanup under the owner locks.

use super::*;

/// Complete native request for one proposer transaction-pack preparation.
#[derive(Clone, Copy, Debug)]
pub struct DagProposerPackPrepareRequest {
    /// DAG proposer cursor identity.
    pub session_id: u64,
    /// Whether transport pressure prevents transaction packing.
    pub network_throttled: bool,
    /// Minimum transaction gas used to bound the queue snapshot.
    pub min_transaction_gas: u64,
    /// Declared-gas ceiling below which EVM estimation is unnecessary.
    pub estimate_gas_limit: u64,
    /// FinalChain head recorded on any queue demotion.
    pub last_block_number: u64,
}

/// Native proposer instruction returned across the unlocked EVM boundary.
#[derive(Clone, Debug)]
pub struct DagProposerPackStep {
    /// Current proposer state-machine instruction.
    pub session: DagProposerSessionStep,
    /// Executor-ready candidates requiring live EVM estimation.
    pub estimate_requests: Vec<TransactionServiceEstimateRequest>,
}

impl DagTransactionService {
    /// Applies the canonical gas policy selected for a proposal period.
    ///
    /// The update is accepted only at the transaction-pack stage, after the
    /// session has resolved its exact proposal period and before any queue
    /// candidate is selected.
    pub fn configure_proposer_gas_policy(
        &self,
        session_id: u64,
        proposal_weight_limit: u64,
        pbft_gas_limit: u64,
        dag_gas_limit: u64,
    ) -> Result<()> {
        self.lock_dag()?.configure_proposer_gas_policy(
            session_id,
            proposal_weight_limit,
            pbft_gas_limit,
            dag_gas_limit,
        )
    }

    /// Prepares one owner-bound proposer transaction-pack stage.
    ///
    /// A throttled request validates and advances only the DAG cursor. Other
    /// requests acquire DAG then transaction, derive private proposal/shard
    /// parameters, snapshot the queue and cache, and either return
    /// executor-ready estimate requests or advance the DAG cursor immediately.
    /// Every guard is released before return. Any failure removes the matching
    /// DAG cursor and aborts only the matching transaction-packing owner.
    pub fn prepare_proposer_pack(
        &self,
        request: DagProposerPackPrepareRequest,
    ) -> Result<DagProposerPackStep> {
        if request.network_throttled {
            let mut dag = self.lock_dag()?;
            let result = (|| {
                let _ = dag.proposer_pack_parameters(request.session_id)?;
                let session = dag.apply_proposer_pack(request.session_id, true, Vec::new())?;
                Ok(DagProposerPackStep {
                    session,
                    estimate_requests: Vec::new(),
                })
            })();
            if result.is_err() {
                dag.abort_proposer_session(request.session_id);
            }
            return result;
        }

        let mut dag = self.lock_dag()?;
        let mut transaction = match self.lock_transaction() {
            Ok(transaction) => transaction,
            Err(error) => {
                dag.abort_proposer_session(request.session_id);
                return Err(error);
            }
        };
        let owner = TransactionPackingOwner::DagProposer(request.session_id);
        let result = (|| {
            let params = dag.proposer_pack_parameters(request.session_id)?;
            let prepared: TransactionServiceProposerPackPrepared = transaction
                .prepare_proposer_pack(
                    owner,
                    params,
                    request.min_transaction_gas,
                    request.estimate_gas_limit,
                    request.last_block_number,
                )?;
            let session = if prepared.request_estimates.is_empty() {
                dag.apply_proposer_pack(request.session_id, false, prepared.selected_transactions)?
            } else {
                dag.proposer_session_step(request.session_id)?
            };
            Ok(DagProposerPackStep {
                session,
                estimate_requests: prepared.request_estimates,
            })
        })();
        match result {
            Ok(report) => Ok(report),
            Err(error) => {
                let _ = transaction.abort_proposer_pack(owner);
                dag.abort_proposer_session(request.session_id);
                Err(error)
            }
        }
    }

    /// Finalizes one proposer pack after the unlocked EVM interval.
    ///
    /// Estimates must match the retained owner-bound candidate sequence exactly.
    /// The method acquires DAG then transaction, validates the DAG stage before
    /// transaction mutation, atomically publishes queue/cache effects, transfers
    /// selected canonical payloads into the DAG cursor, and returns its next
    /// instruction. Count, hash, owner, cache, or DAG errors clean both matching
    /// cursors while preserving any compatibility-owned packing session.
    pub fn finalize_proposer_pack(
        &self,
        session_id: u64,
        estimates: Vec<TransactionPackingEstimate>,
    ) -> Result<DagProposerPackStep> {
        let owner = TransactionPackingOwner::DagProposer(session_id);
        let mut dag = match self.lock_dag() {
            Ok(dag) => dag,
            Err(error) => {
                self.abort_transaction_pack_after_dag_lock_failure(owner);
                return Err(error);
            }
        };
        let mut transaction = match self.lock_transaction() {
            Ok(transaction) => transaction,
            Err(error) => {
                dag.abort_proposer_session(session_id);
                return Err(error);
            }
        };
        let result = (|| {
            let _ = dag.proposer_pack_parameters(session_id)?;
            let finalized: TransactionServiceProposerPackFinalized =
                transaction.finalize_proposer_pack(owner, estimates)?;
            let session =
                dag.apply_proposer_pack(session_id, false, finalized.selected_transactions)?;
            Ok(DagProposerPackStep {
                session,
                estimate_requests: Vec::new(),
            })
        })();
        match result {
            Ok(report) => Ok(report),
            Err(error) => {
                let _ = transaction.abort_proposer_pack(owner);
                let _ = dag.abort_proposer_session(session_id);
                Err(error)
            }
        }
    }

    /// Idempotently aborts one owner-bound proposer pack.
    ///
    /// DAG is locked before transaction. The return is true when either matching
    /// cursor was removed. Other transaction-packing owners are preserved. Lock
    /// poison is returned as a stable error; the DAG cursor is still removed when
    /// transaction locking fails.
    pub fn abort_proposer_pack(&self, session_id: u64) -> Result<bool> {
        let owner = TransactionPackingOwner::DagProposer(session_id);
        let mut dag = match self.lock_dag() {
            Ok(dag) => dag,
            Err(error) => {
                self.abort_transaction_pack_after_dag_lock_failure(owner);
                return Err(error);
            }
        };
        let mut transaction = match self.lock_transaction() {
            Ok(transaction) => transaction,
            Err(error) => {
                dag.abort_proposer_session(session_id);
                return Err(error);
            }
        };
        let transaction_result = transaction.abort_proposer_pack(owner);
        let dag_aborted = dag.abort_proposer_session(session_id);
        let transaction_aborted = transaction_result?;
        Ok(transaction_aborted || dag_aborted)
    }

    /// Best-effort cleanup for a transaction-packing cursor whose DAG sibling
    /// can no longer be locked.
    ///
    /// The caller retains and returns the original DAG poison error. Cleanup is
    /// owner-scoped so a compatibility cursor or another proposer session is
    /// never removed while the DAG domain is unavailable.
    fn abort_transaction_pack_after_dag_lock_failure(&self, owner: TransactionPackingOwner) {
        if let Ok(mut transaction) = self.lock_transaction() {
            let _ = transaction.abort_proposer_pack(owner);
        }
    }
}
