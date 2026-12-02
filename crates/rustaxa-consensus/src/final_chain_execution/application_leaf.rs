//! Defines FinalChain application effects and their execution reports.

use super::*;

/// Terminal result of one application-root FinalChain execution task.
///
/// No session, action cursor, publication plan, or storage handle escapes in
/// this report. Successful reports describe an already durable native
/// FinalChain publication.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainApplicationExecutionReport {
    pub period: FinalChainBlockNumber,
    pub block_hash: [u8; 32],
    pub executed_dag_blocks: u64,
    pub executed_transactions: u64,
    pub status: u8,
    pub error_code: String,
}

/// Concrete EVM and `state_db` leaves used by native FinalChain execution.
///
/// Implementations must not plan consensus work or publish FinalChain storage.
/// Calls are ordered by [`execute_final_chain_application_task`]; failures
/// after staged EVM execution are fail-closed because the current StateAPI has
/// no safe in-process discard primitive.
pub trait FinalChainExecutionLeaf {
    /// Loads the concrete committed descriptor without opening or mutating a
    /// staged transition. The report must echo the request identity.
    fn load_committed_state_descriptor(
        &self,
        request: &FinalChainExternalEvmPreflightRequest,
    ) -> Result<FinalChainExternalEvmPreflightReport, anyhow::Error>;

    /// Loads read-only bridge-contract facts for Rust system-transaction
    /// planning. Reports must echo request identity; policy fields are rebound by
    /// the native owner. Implementations must not select or encode transactions.
    fn load_system_transaction_facts(
        &self,
        request: &FinalChainSystemTransactionFactsRequest,
    ) -> Result<FinalChainSystemTransactionPlanFact, anyhow::Error>;

    /// Executes the complete ordered transaction stream from `prior_state` and
    /// returns exact receipt facts and the post-transaction root without
    /// committing state.
    fn execute_transactions(
        &self,
        request: &FinalChainEvmExecutionRequest,
    ) -> Result<FinalChainEvmExecutionReport, anyhow::Error>;

    /// Applies the Rust-planned rewards boundary to the same staged transition
    /// and returns the exact post-rewards root without committing state.
    fn distribute_rewards(
        &self,
        request: &FinalChainEvmRewardsRequest,
    ) -> Result<FinalChainEvmRewardsReport, anyhow::Error>;

    /// Applies rewards with the exact opaque plan owned by the application session.
    ///
    /// A staged native leaf consumes its native session using this plan. Legacy
    /// leaves retain their existing rewards request behavior. Borrowing the plan
    /// grants no ability to commit the rewards runtime or publish FinalChain.
    fn distribute_rewards_with_native_plan(
        &self,
        request: &FinalChainEvmRewardsRequest,
        _plan: &FinalChainPreparedExternalEvmRewardsStatsPlan,
    ) -> Result<FinalChainEvmRewardsReport, anyhow::Error> {
        self.distribute_rewards(request)
    }

    /// Returns exact invocation-time context for a Rust staged-native adapter.
    ///
    /// Legacy leaves return `None`. Opt-in adapters must error if their context
    /// is unavailable and return `Some` even for an empty call stream. This read
    /// cannot execute more code, mutate staged state, or publish either database.
    fn native_projection_context(
        &self,
        _request_id: [u8; 32],
        _projection_hash: [u8; 32],
    ) -> Result<
        Option<crate::native_projection_context::FinalChainNativeProjectionContext>,
        anyhow::Error,
    > {
        Ok(None)
    }

    /// Returns expected lifecycle evidence before the context is consumed.
    fn native_lifecycle_authority(
        &self,
        _request_id: [u8; 32],
        _projection_hash: [u8; 32],
    ) -> Result<Option<crate::native_projection_context::FinalChainLifecycleAuthority>, anyhow::Error>
    {
        Ok(None)
    }

    fn native_delayed_view(
        &self,
        _request_id: [u8; 32],
        _projection_hash: [u8; 32],
    ) -> Result<
        Option<std::rc::Rc<crate::native_session::frozen_eligibility::FrozenEligibility>>,
        anyhow::Error,
    > {
        Ok(None)
    }

    /// Attempts the already-approved concrete commit and reports the exact
    /// descriptor observed afterward. It must not publish FinalChain storage.
    fn commit_staged_state(
        &self,
        request: &FinalChainExternalEvmStateCommitIntent,
    ) -> Result<FinalChainExternalEvmStateCommitResult, anyhow::Error>;

    /// Discards the exact staged marker and reopens concrete execution at the
    /// marker's prior committed descriptor.
    fn discard_staged_state(
        &self,
        _request: &FinalChainExternalEvmDiscardRequest,
    ) -> Result<FinalChainExternalEvmDiscardReport, anyhow::Error> {
        anyhow::bail!("FINAL_CHAIN_CONCRETE_DISCARD_LEAF_UNAVAILABLE")
    }
}

pub(super) fn committed_application_report(
    final_chain: &FinalChain,
    commit: FinalChainExecutionCommitReport,
) -> Result<FinalChainApplicationExecutionReport, anyhow::Error> {
    let block_hash: [u8; 32] = final_chain
        .block_hash(commit.period)?
        .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_APPLICATION_COMMITTED_HASH_MISSING"))?
        .try_into()
        .map_err(|_| anyhow::anyhow!("FINAL_CHAIN_APPLICATION_COMMITTED_HASH_INVALID_LENGTH"))?;
    Ok(FinalChainApplicationExecutionReport {
        period: commit.period,
        block_hash,
        executed_dag_blocks: commit.executed_dag_blocks,
        executed_transactions: commit.executed_transactions,
        status: commit.status,
        error_code: commit.error_code,
    })
}
