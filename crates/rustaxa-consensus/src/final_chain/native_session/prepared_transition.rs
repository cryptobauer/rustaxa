//! Detached native execution and its consumed terminal result.
use super::execution_probe::CapturedNativeContext;
use super::*;
use crate::final_chain::native_predecessor::{CapturedNativePredecessor, TrieCallRules};
use std::sync::Arc;

mod dry_run;
pub use dry_run::{FinalChainCheckpointSimulation, FinalChainImportedNativeSimulation};
mod trie_calls;
pub(super) mod trie_claims;
mod trie_custody;
pub(super) mod trie_registry;
mod trie_slashing;
mod trie_views;
pub(in crate::final_chain) use trie_calls::TrieCalls;

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(in crate::final_chain) struct TrieStakeDelta {
    pub(in crate::final_chain) delegated: num_bigint::BigInt,
    pub(in crate::final_chain) votes: num_bigint::BigInt,
}

impl TrieStakeDelta {
    pub(in crate::final_chain) fn add(&mut self, other: &Self) {
        self.delegated += &other.delegated;
        self.votes += &other.votes;
    }
}

enum Session {
    Materialized(Box<FinalChainNativeSession<'static>>),
    Trie(Box<TrieCalls>),
}

/// Native execution from an actual captured predecessor. Drop discards changes.
pub struct FinalChainPreparedNativeSession {
    session: Session,
    owner: Arc<FinalChain>,
    period: FinalChainBlockNumber,
    request_id: [u8; 32],
    delayed: std::rc::Rc<frozen_eligibility::FrozenEligibility>,
    aborted: bool,
    context: CapturedNativeContext,
    source: CapturedNativePredecessor,
    state_api_epoch: u64,
    generation: u64,
}

/// Rewards and writes of a completed native transition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalChainFinishedNativeRewards {
    /// Rewards and end-block phases in execution order.
    pub boundaries: Vec<crate::native_projection_context::FinalChainNativeRewardsBoundary>,
    /// Minted tokens for the FinalChain header.
    pub total_reward: DposTokenAmount,
    /// Account balance changes in execution order.
    pub account_mutations: Vec<FinalChainNativeOrdinaryMutation>,
    /// Contract storage writes in execution order.
    pub raw_mutations: Vec<FinalChainNativeRawMutation>,
    pub(in crate::final_chain) dpos_snapshot: Option<DposSnapshot>,
    pub(in crate::final_chain) scheduler_successor:
        Option<FinalChainPreparedRewardSchedulerSuccessor>,
}

impl From<FinalChainNativeRewardsOutcome> for FinalChainFinishedNativeRewards {
    fn from(value: FinalChainNativeRewardsOutcome) -> Self {
        Self {
            boundaries: value.boundaries,
            total_reward: value.total_reward,
            account_mutations: value.account_mutations,
            raw_mutations: value.raw_mutations,
            dpos_snapshot: Some(value.dpos_snapshot),
            scheduler_successor: value.scheduler_successor,
        }
    }
}

/// One completed native transition. Copied reward data cannot create this token.
/// Independent projection checks and certified admission are still required.
pub struct FinalChainFinishedNativeTransition {
    pub(in crate::final_chain) owner: Arc<FinalChain>,
    pub(in crate::final_chain) stake_delta: TrieStakeDelta,
    pub(in crate::final_chain) plan: FinalChainPreparedExternalEvmRewardsStatsPlan,
    pub(in crate::final_chain) outcome: FinalChainFinishedNativeRewards,
    pub(in crate::final_chain) source: CapturedNativePredecessor,
    pub(in crate::final_chain) context: CapturedNativeContext,
    pub(in crate::final_chain) state_api_epoch: u64,
    pub(in crate::final_chain) generation: u64,
    pub(in crate::final_chain) request_id: [u8; 32],
    pub(in crate::final_chain) basis: reward_scheduler::FinalChainRewardSchedulerBasis,
    pub(in crate::final_chain) delayed: std::rc::Rc<frozen_eligibility::FrozenEligibility>,
}

impl FinalChainPreparedNativeSession {
    #[allow(
        clippy::too_many_arguments,
        reason = "The transition records distinct outputs from the same captured session."
    )]
    pub(in crate::final_chain) fn from_captured_session(
        mut session: FinalChainNativeSession<'_>,
        owner: &Arc<FinalChain>,
        source: CapturedNativePredecessor,
        parent: Arc<DposSnapshot>,
        committed: FinalChainExternalEvmCommittedStateDescriptor,
        selected: rustaxa_types::concrete_state::ConcreteStateIdentity,
        state_api_epoch: u64,
        generation: u64,
        reader: Arc<rustaxa_storage::ConcreteCheckpointReaders>,
    ) -> Result<Self, FinalChainNativeSessionError> {
        source.validate(owner)?;
        session.captured_rewards_parent = Some(parent);
        let context = CapturedNativeContext::install(
            &mut session,
            committed,
            selected,
            state_api_epoch,
            generation,
            reader,
        )?;
        let transition = Self {
            owner: Arc::clone(owner),
            period: session.pending_period,
            request_id: session
                .request_id
                .ok_or(FinalChainNativeSessionError::UnboundRewards)?,
            delayed: session.delayed_physical.as_ref().cloned().ok_or_else(|| {
                FinalChainNativeSessionError::Domain("native delayed source unavailable".into())
            })?,
            aborted: false,
            session: Session::Materialized(Box::new(session.into_owned(owner)?)),
            context,
            source,
            state_api_epoch,
            generation,
        };
        transition.check_context()?;
        Ok(transition)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Bind the imported predecessor and both roots to the execution request."
    )]
    pub(in crate::final_chain) fn from_trie(
        owner: &Arc<FinalChain>,
        source: CapturedNativePredecessor,
        request_id: [u8; 32],
        pending: FinalChainBlockNumber,
        committed: FinalChainExternalEvmCommittedStateDescriptor,
        selected: rustaxa_types::concrete_state::ConcreteStateIdentity,
        state_api_epoch: u64,
        generation: u64,
        reader: Arc<rustaxa_storage::ConcreteCheckpointReaders>,
    ) -> Result<Self, FinalChainNativeSessionError> {
        source.validate(owner)?;
        let (context, delayed) = CapturedNativeContext::capture(
            owner,
            request_id,
            pending,
            committed,
            selected,
            state_api_epoch,
            generation,
            reader,
        )?;
        Ok(Self {
            owner: Arc::clone(owner),
            period: pending,
            request_id,
            delayed,
            aborted: false,
            session: Session::Trie(Box::default()),
            context,
            source,
            state_api_epoch,
            generation,
        })
    }

    fn check_context(&self) -> Result<(), FinalChainNativeSessionError> {
        self.context.validate(&self.owner)?;
        self.source.validate(&self.owner)?;
        self.context.validate(&self.owner)
    }

    fn before(&mut self) -> Result<(), FinalChainNativeSessionError> {
        if self.aborted {
            return Err(FinalChainNativeSessionError::Aborted);
        }
        self.check_context().inspect_err(|_| self.aborted = true)
    }

    fn after<T>(
        &mut self,
        result: Result<T, FinalChainNativeSessionError>,
    ) -> Result<T, FinalChainNativeSessionError> {
        let result = self.check_context().and(result);
        result.inspect_err(|_| self.aborted = true)
    }

    /// Checks the retained owner and source before the next operation.
    pub fn validate_context(&mut self) -> Result<(), FinalChainNativeSessionError> {
        self.before()
    }

    /// Returns the correction identity of the captured source.
    pub fn correction_stage(&self) -> rustaxa_types::evm_correction::CorrectionStage {
        self.owner.correction_stage_at(self.period)
    }

    /// Prepares one invocation against the current journal.
    pub fn prepare(
        &mut self,
        request: &FinalChainNativeRequest,
        state: &dyn FinalChainNativeStateRead,
    ) -> Result<FinalChainNativeGasQuote, FinalChainNativeSessionError> {
        self.before()?;
        let result = match &mut self.session {
            Session::Materialized(session) => session.prepare(request, state),
            Session::Trie(calls) => calls.prepare(&self.owner, self.period, request, state),
        };
        self.after(result)
    }

    /// Runs one exact prepared invocation in private native state.
    pub fn invoke(
        &mut self,
        request: &FinalChainNativeRequest,
        quote: FinalChainNativeGasQuote,
        state: &dyn FinalChainNativeStateRead,
    ) -> Result<FinalChainNativeInvocationResult, FinalChainNativeSessionError> {
        self.before()?;
        let result = match &mut self.session {
            Session::Materialized(session) => session.invoke(request, quote, state),
            Session::Trie(calls) => calls.invoke(
                &self.source.call_rules(),
                &self.delayed.state,
                request,
                quote,
                state,
            ),
        };
        self.after(result)
    }

    /// Takes aliases before input changes consume the completed invocation.
    pub fn input_aliases(
        &mut self,
        id: FinalChainNativeInvocationId,
    ) -> Result<Vec<FinalChainNativeInputAlias>, FinalChainNativeSessionError> {
        self.before()?;
        let result = match &mut self.session {
            Session::Materialized(session) => session.input_aliases(id),
            Session::Trie(calls) => calls.input_aliases(id),
        };
        self.after(result)
    }

    /// Takes input changes from the last completed invocation.
    pub fn input_mutations(
        &mut self,
        id: FinalChainNativeInvocationId,
    ) -> Result<Vec<FinalChainNativeInputMutation>, FinalChainNativeSessionError> {
        self.before()?;
        let result = match &mut self.session {
            Session::Materialized(session) => session.input_mutations(id),
            Session::Trie(calls) => calls.input_mutations(id),
        };
        self.after(result)
    }

    /// Finishes rewards once and retains the exact plan and source.
    pub fn finish_rewards(
        mut self,
        plan: FinalChainPreparedExternalEvmRewardsStatsPlan,
        state: &dyn FinalChainNativeStateRead,
    ) -> Result<FinalChainFinishedNativeTransition, FinalChainNativeSessionError> {
        self.before()?;
        let result = match &mut self.session {
            Session::Materialized(session) => session.finish_rewards(&plan, state).map(Into::into),
            Session::Trie(calls) if calls.has_outstanding_quote() => {
                Err(FinalChainNativeSessionError::QuoteOutstanding)
            }
            Session::Trie(calls) => rewards::finish_trie_rewards(
                &self.owner,
                self.request_id,
                self.period,
                self.delayed.basis,
                &plan,
                state,
                &calls.stake_delta,
            ),
        };
        let outcome = self.after(result)?;
        let basis = self.delayed.basis;
        Ok(FinalChainFinishedNativeTransition {
            owner: self.owner,
            stake_delta: match self.session {
                Session::Trie(calls) => calls.stake_delta,
                Session::Materialized(_) => TrieStakeDelta::default(),
            },
            plan,
            outcome,
            source: self.source,
            context: self.context,
            state_api_epoch: self.state_api_epoch,
            generation: self.generation,
            request_id: self.request_id,
            basis,
            delayed: self.delayed,
        })
    }
}

impl FinalChainFinishedNativeTransition {
    /// Repeats trie execution against the publication reader.
    pub(in crate::final_chain) fn trie_rewards(
        &self,
        state: &dyn FinalChainNativeStateRead,
    ) -> anyhow::Result<Option<FinalChainPreparedRewardSchedulerSuccessor>> {
        if self.outcome.dpos_snapshot.is_some() {
            return Ok(None);
        }
        let replay = rewards::finish_trie_rewards(
            &self.owner,
            self.request_id,
            self.plan.period,
            self.basis,
            &self.plan,
            state,
            &self.stake_delta,
        )
        .map_err(|error| anyhow::anyhow!("Trie rewards replay failed: {error:?}"))?;
        anyhow::ensure!(
            replay == self.outcome,
            "Trie rewards replay disagrees with execution"
        );
        Ok(replay.scheduler_successor)
    }

    /// Encodes the canonical reward inputs from the completed plan.
    pub fn rewards_input(&self) -> Vec<u8> {
        crate::concrete_state_projection::encode_concrete_rewards_input(
            &self.plan.distribution_stats,
        )
    }

    /// Borrows the terminal effects for validation before publication.
    pub fn rewards(&self) -> &FinalChainFinishedNativeRewards {
        &self.outcome
    }
}
