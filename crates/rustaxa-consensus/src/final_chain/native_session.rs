//! Ordered, unpublished execution of selected FinalChain native mutations.
//!
//! This module exposes consensus-owned staged sessions for DPoS reads and the
//! selected `setCommission`, `delegate`, V1/V2 `undelegate`, and V1/V2
//! confirmation, cancellation, reward claims and validator metadata mutations.
//! Partial redelegation authenticates complete zero-reward snapshots; its
//! selector uses funding/depth/value admission before fixed-word Go ABI unpack.
//! The exact active Phalaenopsis escrow selector reuses a pure native kernel;
//! its value transfer remains owned by the ordinary frame.
//! Metadata updates use selector-first admission, a pinned Go ABI codec and
//! consistent owner/info/membership rows; sparse/orphan metadata remains a gap.
//! Sessions reuse existing decoders,
//! gas policy and business kernels. Pending execution advances from the
//! finalized parent; historical simulation starts from an exact finalized
//! snapshot behind a wrapper that cannot finish rewards or publish. Transaction fees, CALL value
//! transfer, nonces, frame rollback, receipts, and publication remain outside
//! this boundary.

use super::*;
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteReadError, ConcreteStorageKey};

mod binding;
mod invoke;
mod model;
mod prepare;
mod simulation;

pub use model::{
    FinalChainNativeCallKind, FinalChainNativeGasQuote, FinalChainNativeInputAlias,
    FinalChainNativeInputAliasScope, FinalChainNativeInputMutation, FinalChainNativeInvocationId,
    FinalChainNativeInvocationResult, FinalChainNativeOutcome, FinalChainNativeRequest,
    FinalChainNativeSessionError, FinalChainNativeStageEvent, FinalChainNativeStateRead,
    FinalChainNativeStateReadError, FinalChainNativeStatus, FinalChainNativeValue,
};

pub(super) mod account;
mod claim_all;
pub(super) mod claims;
mod concrete_checkpoint;
pub(super) mod context_replay;
pub(super) mod custody;
mod execution_probe;
pub mod frozen_eligibility;
mod prepared_transition;
mod query;
pub(super) mod raw;
mod registration;
pub(super) mod rewards;
pub(super) mod semantic_port;
mod slashing;
mod trace_reads;
mod validator_info;
pub mod vote_inputs;

#[cfg(test)]
mod cancel_custody_reference_tests;
#[cfg(test)]
mod claim_all_reference_tests;
#[cfg(test)]
mod claims_reference_tests;
#[cfg(test)]
mod native_integration_tests;
#[cfg(test)]
mod registry_reference_tests;
#[cfg(test)]
mod retained_commission_reference_tests;
#[cfg(test)]
mod v1_custody_reference_tests;

pub use account::{FinalChainNativeAccount, FinalChainNativeOrdinaryMutation};
pub use concrete_checkpoint::ConcreteCheckpointNativeStateRead;
pub use execution_probe::FinalChainNativeExecutionProbe;
pub use prepared_transition::{
    FinalChainCheckpointSimulation, FinalChainFinishedNativeRewards,
    FinalChainFinishedNativeTransition, FinalChainImportedNativeSimulation,
    FinalChainPreparedNativeSession,
};
pub(in crate::final_chain) use prepared_transition::{TrieCalls, TrieStakeDelta};
pub use raw::{
    FinalChainNativeRawMutation, FinalChainNativeRawOperation, FinalChainNativeRawValue,
    FinalChainNativeRawValueError,
};
pub use rewards::FinalChainNativeRewardsOutcome;

/// Contract registered by the required consensus-native composition.
/// Registry membership is independent of account presence and stored bytecode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FinalChainNativeContractKind {
    /// DPoS is registered at every period.
    Dpos,
    /// Slashing is registered from the configured Magnolia period.
    Slashing,
}

#[derive(Clone)]
struct PreparedSetCommission {
    transaction: DposTransaction,
    validator: [u8; 20],
    validator_key: ConcreteStorageKey,
    validator_read: ConcreteRead<Vec<u8>>,
    owner_key: ConcreteStorageKey,
    owner_read: ConcreteRead<Vec<u8>>,
}

#[derive(Clone)]
enum PreparedKind {
    NestedCallRejected,
    NonPayable,
    InsufficientGas,
    AbiFailure(String),
    EscrowTransfer,
    SetCommission(Box<PreparedSetCommission>),
    SelectedCustody(DposTransaction),
    ClaimAll(claim_all::PreparedClaimAll),
    CurrentClaimAll(claim_all::PreparedCurrentClaimAll),
    LegacyClaimAll(claim_all::PreparedLegacyClaimAll),
    Query {
        transaction: DposTransaction,
        abi_data_len: usize,
    },
    Slashing(Vec<u8>),
}

#[derive(Clone)]
struct PreparedCall {
    request: FinalChainNativeRequest,
    quote: FinalChainNativeGasQuote,
    kind: PreparedKind,
}

/// Constructor provenance for bounded historical mutation authority.
/// An unbound pending session is not a historical simulation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NativeSessionOrigin {
    PendingPeriod,
    HistoricalSimulation,
    CurrentHistoricalTrace,
    HistoricalTrace,
    HistoricalTraceBoundary,
    ClaimAllNonPayable,
}

impl NativeSessionOrigin {
    fn is_claim_all_trace(self) -> bool {
        matches!(self, Self::HistoricalTrace | Self::HistoricalTraceBoundary)
    }
}

enum NativeSessionOwner<'a> {
    Borrowed(&'a FinalChain),
    Owned(std::sync::Arc<FinalChain>),
}

impl std::ops::Deref for NativeSessionOwner<'_> {
    type Target = FinalChain;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Borrowed(chain) => chain,
            Self::Owned(chain) => chain.as_ref(),
        }
    }
}

/// A successful source selection used by a synthetic historical session.
#[cfg(feature = "synthetic-fixtures")]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SyntheticNativeOrigin {
    /// The selected source role.
    pub role: &'static str,
    /// The coordinate passed to the actual source operation.
    pub period: FinalChainBlockNumber,
}

/// Single-period staged native kernel state.
///
/// The session begins from an exact finalized DPoS snapshot. Pending sessions
/// advance the reward-reference graph; historical simulation retains its exact
/// finalized period. Neither constructor publishes state. Successful raw mutations advance this state even when a surrounding
/// ordinary EVM frame later rolls back.
pub struct FinalChainNativeSession<'a> {
    final_chain: NativeSessionOwner<'a>,
    origin: NativeSessionOrigin,
    #[cfg(feature = "synthetic-fixtures")]
    synthetic_origins: Vec<SyntheticNativeOrigin>,
    request_id: Option<[u8; 32]>,
    /// Immutable process-local cleanup timer issued by this FinalChain. It is
    /// present only for execution bound to a live StateAPI epoch.
    reward_scheduler_basis: Option<reward_scheduler::FinalChainRewardSchedulerBasis>,
    pending_period: FinalChainBlockNumber,
    period_start_total_vote_count: u64,
    period_start_amount_delegated: U256,
    next_sequence: u64,
    completed_input_invocation: Option<FinalChainNativeInvocationId>,
    input_mutations: Vec<FinalChainNativeInputMutation>,
    input_aliases: Vec<FinalChainNativeInputAlias>,
    borrowed_vrf_keys: std::collections::BTreeMap<[u8; 20], ConcreteStorageKey>,
    dpos_state: DposSnapshot,
    captured_rewards_parent: Option<std::sync::Arc<DposSnapshot>>,
    eligibility_state: DposSnapshot,
    eligibility_period: FinalChainBlockNumber,
    delayed_physical: Option<std::rc::Rc<frozen_eligibility::FrozenEligibility>>,
    prepared: Option<PreparedCall>,
    aborted: bool,
    finished_rewards: bool,
    /// Exact slashing state last produced by a verified staged proof.
    verified_slashing: Option<slashing::VerifiedSlashingState>,
    trace_readers: std::cell::RefCell<trace_reads::TraceReadCaches>,
}

/// Disposable native execution over one finalized historical DPoS state.
/// A bounded trace uses a separate origin and private execution context.
///
/// This owning wrapper exposes the normal prepare/invoke protocol but no
/// rewards, persistence, snapshot extraction or publication surface. Dropping
/// it discards the complete staged DPoS state and invocation sequence.
pub struct FinalChainNativeSimulation<'a> {
    session: FinalChainNativeSession<'a>,
}

impl FinalChainNativeSession<'_> {
    fn into_owned(
        self,
        owner: &std::sync::Arc<FinalChain>,
    ) -> Result<FinalChainNativeSession<'static>, FinalChainNativeSessionError> {
        let FinalChainNativeSession {
            final_chain,
            origin,
            #[cfg(feature = "synthetic-fixtures")]
            synthetic_origins,
            request_id,
            reward_scheduler_basis,
            pending_period,
            period_start_total_vote_count,
            period_start_amount_delegated,
            next_sequence,
            completed_input_invocation,
            input_mutations,
            input_aliases,
            borrowed_vrf_keys,
            dpos_state,
            captured_rewards_parent,
            eligibility_state,
            eligibility_period,
            delayed_physical,
            prepared,
            aborted,
            finished_rewards,
            verified_slashing,
            trace_readers,
        } = self;
        match final_chain {
            NativeSessionOwner::Borrowed(actual_owner)
                if std::ptr::eq(actual_owner, owner.as_ref()) => {}
            _ => {
                return Err(FinalChainNativeSessionError::Domain(
                    "native session owner mismatch".to_owned(),
                ));
            }
        }
        Ok(FinalChainNativeSession {
            final_chain: NativeSessionOwner::Owned(std::sync::Arc::clone(owner)),
            origin,
            #[cfg(feature = "synthetic-fixtures")]
            synthetic_origins,
            request_id,
            reward_scheduler_basis,
            pending_period,
            period_start_total_vote_count,
            period_start_amount_delegated,
            next_sequence,
            completed_input_invocation,
            input_mutations,
            input_aliases,
            borrowed_vrf_keys,
            dpos_state,
            captured_rewards_parent,
            eligibility_state,
            eligibility_period,
            delayed_physical,
            prepared,
            aborted,
            finished_rewards,
            verified_slashing,
            trace_readers,
        })
    }

    /// Returns the fixed correction identity retained by the session owner.
    pub fn correction_stage(&self) -> rustaxa_types::evm_correction::CorrectionStage {
        self.final_chain.correction_stage_at(self.pending_period)
    }

    /// Installs the independently bound view before any native invocation.
    pub fn install_pending_delayed_view(
        &mut self,
        view: std::rc::Rc<frozen_eligibility::FrozenEligibility>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.origin == NativeSessionOrigin::PendingPeriod
                && self.next_sequence == 0
                && self.prepared.is_none()
                && self.request_id == Some(view.request_id)
                && self.reward_scheduler_basis == Some(view.basis)
                && self.pending_period.as_u64() == view.pending
                && self.eligibility_period.as_u64() == view.state.identity.period.as_u64(),
            "FINAL_CHAIN_DELAYED_SESSION_BINDING_MISMATCH"
        );
        anyhow::ensure!(
            self.delayed_physical.is_none(),
            "FINAL_CHAIN_DELAYED_VIEW_ALREADY_SET"
        );
        self.delayed_physical = Some(view);
        Ok(())
    }
    /// Returns aliases before input_mutations consumes the completed invocation.
    pub fn input_aliases(
        &mut self,
        id: FinalChainNativeInvocationId,
    ) -> Result<Vec<FinalChainNativeInputAlias>, FinalChainNativeSessionError> {
        if self.aborted || self.completed_input_invocation != Some(id) {
            return Err(FinalChainNativeSessionError::NotPrepared);
        }
        Ok(std::mem::take(&mut self.input_aliases))
    }

    fn synchronize_borrowed_vrf(
        &mut self,
        state: &dyn FinalChainNativeStateRead,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        for (validator, key) in &self.borrowed_vrf_keys {
            if let Some(current) = self.dpos_state.vrf_keys.get_mut(validator)
                && let Some(value) = state.borrowed_raw_storage(DPOS_CONTRACT_ADDRESS, key)
            {
                *current = value.try_into().map_err(|_| {
                    FinalChainNativeSessionError::RawIntegrity("borrowed VRF input width".into())
                })?;
            }
        }
        Ok(())
    }

    /// Returns borrowed-input effects for exactly the last completed invocation.
    /// The frame applies these once to aliased caller memory, before return copy.
    pub fn input_mutations(
        &mut self,
        id: FinalChainNativeInvocationId,
    ) -> std::result::Result<Vec<FinalChainNativeInputMutation>, FinalChainNativeSessionError> {
        if self.aborted || self.completed_input_invocation != Some(id) {
            return Err(FinalChainNativeSessionError::NotPrepared);
        }
        self.completed_input_invocation = None;
        Ok(std::mem::take(&mut self.input_mutations))
    }
    fn validate_request(
        &self,
        request: &FinalChainNativeRequest,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        validate_native_request(
            &self.final_chain,
            self.pending_period,
            self.next_sequence,
            request,
        )
    }

    fn validator_facts(
        &self,
        snapshot: &DposSnapshot,
        validator: [u8; 20],
    ) -> std::result::Result<(U256, u16, u64, u64, u16), FinalChainNativeSessionError> {
        semantic_port::snapshot_validator_facts(snapshot, validator)
    }

    fn encode_validator_row(
        &self,
        snapshot: &DposSnapshot,
        validator: [u8; 20],
    ) -> std::result::Result<Vec<u8>, FinalChainNativeSessionError> {
        encode_persisted_validator_row(
            snapshot,
            validator,
            self.final_chain.magnolia_active(self.pending_period),
        )
        .map_err(custody::map_kernel_error)
    }
}

fn validate_native_request(
    owner: &FinalChain,
    period: FinalChainBlockNumber,
    sequence: u64,
    request: &FinalChainNativeRequest,
) -> Result<(), FinalChainNativeSessionError> {
    if request.period != period {
        return Err(FinalChainNativeSessionError::PeriodMismatch);
    }
    if request.id.sequence != sequence {
        return Err(FinalChainNativeSessionError::OutOfSequence {
            expected: sequence,
            actual: request.id.sequence,
        });
    }
    if request.depth == 0
        && matches!(
            request.kind,
            FinalChainNativeCallKind::CallCode | FinalChainNativeCallKind::DelegateCall
        )
    {
        return Err(FinalChainNativeSessionError::UnsupportedCallKind);
    }
    if owner
        .native_contract_kind(request.period, request.contract)
        .is_none()
        || !request.has_valid_state_context()
    {
        return Err(FinalChainNativeSessionError::UnsupportedAddress);
    }
    Ok(())
}

type ValidatorFacts = (U256, u16, u64, u64, u16);

fn exact_rlp<'a>(
    bytes: &'a [u8],
    label: &str,
) -> std::result::Result<Rlp<'a>, FinalChainNativeSessionError> {
    let rlp = Rlp::new(bytes);
    if rlp
        .payload_info()
        .map_err(|error| raw_integrity(label, error))?
        .total()
        != bytes.len()
    {
        return Err(FinalChainNativeSessionError::RawIntegrity(format!(
            "{label} has trailing bytes"
        )));
    }
    Ok(rlp)
}

fn decode_legacy_validator(
    rlp: &Rlp<'_>,
    undelegations_count: u16,
) -> std::result::Result<ValidatorFacts, FinalChainNativeSessionError> {
    if rlp
        .item_count()
        .map_err(|error| raw_integrity("legacy validator item count", error))?
        != 4
    {
        return Err(FinalChainNativeSessionError::RawIntegrity(
            "setCommission embedded validator row has the wrong shape".to_owned(),
        ));
    }
    Ok((
        rlp.val_at(0)
            .map_err(|error| raw_integrity("validator stake", error))?,
        rlp.val_at(1)
            .map_err(|error| raw_integrity("validator commission", error))?,
        rlp.val_at(2)
            .map_err(|error| raw_integrity("validator last commission change", error))?,
        rlp.val_at(3)
            .map_err(|error| raw_integrity("validator reward head", error))?,
        undelegations_count,
    ))
}

fn raw_integrity(label: &str, error: impl std::fmt::Display) -> FinalChainNativeSessionError {
    FinalChainNativeSessionError::RawIntegrity(format!("{label}: {error}"))
}

fn checked_undelegations_count(
    snapshot: &DposSnapshot,
    validator: [u8; 20],
) -> std::result::Result<u16, FinalChainNativeSessionError> {
    checked_dpos_undelegations_count_for_validator(snapshot, validator)
        .map_err(custody::map_kernel_error)
}

#[cfg(test)]
mod tests;
