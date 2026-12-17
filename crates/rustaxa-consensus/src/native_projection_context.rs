//! Invocation-time ordinary account evidence for opt-in concrete execution.
//!
//! This sidecar supplies frame facts and signed balances outside the projection codec.
//! It is bound to the exact application request and projection bytes, whose
//! lineage must already have passed ordinary concrete pair validation. These
//! are executor facts, not intermediate trie proofs or publication authority.

use crate::concrete_state_projection::{
    FinalChainConcreteProjectionVersion, FinalChainConcreteState,
    FinalChainConcreteStateProjection, concrete_projection_digest,
    decode_concrete_state_projection, encode_concrete_state_projection,
};
use crate::native_session::{
    FinalChainNativeAccount, FinalChainNativeCallKind, FinalChainNativeOrdinaryMutation,
    FinalChainNativeRawMutation, FinalChainNativeRawOperation, FinalChainNativeRequest,
};
use anyhow::{Result, ensure};
use num_bigint::BigUint;
use std::collections::{BTreeMap, BTreeSet};

mod lifecycle;
#[cfg(feature = "synthetic-fixtures")]
mod lineage_diagnostic;

pub(crate) use lifecycle::{LifecycleErasedMutation, LifecycleTransactionRaw, fold_lifecycle_raw};
#[cfg(feature = "synthetic-fixtures")]
use lineage_diagnostic::dispatch_lineage_diagnostic;

/// Current ordinary facts and ordered effects for exactly one native call.
///
/// A validator must independently execute the selected native kernel against
/// these account facts and compare both effect streams. It then discards that
/// scratch ordinary state: transaction account projections own which ordinary
/// effects survived enclosing rollback. Semantic/native state persists across
/// invocation replay independently of ordinary rollback.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalChainNativeInvocationContext {
    /// Complete prepared frame request, including inherited static mode.
    pub request: FinalChainNativeRequest,
    /// Unique invocation-time accounts actually supplied to the native kernel.
    /// Absence must have zero nonce and balance; no missing read means zero.
    pub accounts: Vec<([u8; 20], FinalChainNativeAccount)>,
    /// Unique exact raw values read from the current native lane. Read-only
    /// owner/metadata keys belong here even when no mutation targets them.
    pub raw_reads: Vec<FinalChainNativeRawRead>,
    /// Original ordinary effects before any enclosing rollback.
    pub ordinary_mutations: Vec<FinalChainNativeOrdinaryMutation>,
    /// Original raw effects in native operation order.
    pub raw_mutations: Vec<FinalChainNativeRawMutation>,
}

/// One exact raw observation from the current execution journal.
/// Reads must be unique per phase; repeated reads observe the same pre-outcome
/// journal state. Raw effects from earlier calls remain visible across rollback.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalChainNativeRawRead {
    /// Native contract owning the logical row.
    pub address: [u8; 20],
    /// Logical, unhashed storage key.
    pub key: rustaxa_types::concrete_state::ConcreteStorageKey,
    /// Exact classified raw bytes, including present empty tombstones.
    pub value: rustaxa_types::concrete_state::ConcreteRead<Vec<u8>>,
}

/// One actual terminal phase in executor order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FinalChainNativeRewardsPhase {
    Distribution {
        source_period: u64,
        ordinal: usize,
        executed: bool,
    },
    DeferredEndBlock,
    SlashingCleanup,
}

/// Half-open ranges into the original ordered raw and ordinary effect vectors.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalChainNativeRewardsBoundary {
    pub phase: FinalChainNativeRewardsPhase,
    pub raw_start: usize,
    pub raw_end: usize,
    pub ordinary_start: usize,
    pub ordinary_end: usize,
}

/// Current-state evidence and ordered effects for the single terminal rewards phase.
/// The application supplies the opaque reward plan separately; no reward facts
/// or publication authority are invented by this executor context.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FinalChainNativeRewardsContext {
    /// Actual terminal phase boundaries, in execution order.
    pub boundaries: Vec<FinalChainNativeRewardsBoundary>,
    /// Exact current ordinary accounts read after all transactions.
    pub accounts: Vec<([u8; 20], FinalChainNativeAccount)>,
    /// Exact current native raw reads before rewards/end-block effects apply.
    pub raw_reads: Vec<FinalChainNativeRawRead>,
    /// Ordered custody credits and other ordinary reward effects.
    pub ordinary_mutations: Vec<FinalChainNativeOrdinaryMutation>,
    /// Ordered rewards and end-block native raw effects.
    pub raw_mutations: Vec<FinalChainNativeRawMutation>,
}

/// One executor lifecycle event. Frame and creation identifiers are event indexes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FinalChainLifecycleEvent {
    FrameOpened {
        parent: Option<usize>,
    },
    AccountCreated {
        address: [u8; 20],
        frame: Option<usize>,
        saved_absent: bool,
    },
    NativeStarted {
        transaction: u32,
        sequence: u64,
    },
    NativeObserved {
        transaction: u32,
        sequence: u64,
    },
    NativeInputChanged {
        sequence: u64,
        address: [u8; 20],
        key: rustaxa_types::concrete_state::ConcreteStorageKey,
        previous: [u8; 32],
        value: [u8; 32],
    },
    TransactionEnd {
        observations: usize,
    },
    AccountReset {
        address: [u8; 20],
        creation: usize,
        rollback_frame: usize,
    },
}

/// Claimed events for one transaction and executor instance.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalChainLifecycleReceipt {
    /// V2 logical state used by the journal view after transaction settlement.
    pub logical_state: Option<FinalChainConcreteState>,
    pub transaction_position: u32,
    pub transaction_hash: [u8; 32],
    pub token: u64,
    pub event_count: usize,
    pub events: Vec<FinalChainLifecycleEvent>,
}

/// Trusted adapter input retained independently of mutable context claims.
/// This is not a verified token for use by an untrusted caller.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalChainLifecycleAuthority {
    pub request_id: [u8; 32],
    pub state_api_epoch: u64,
    pub projection_hash: [u8; 32],
    pub receipts: Vec<FinalChainLifecycleReceipt>,
}

/// Exact request/projection binding for the optional Rust execution context.
///
/// An adapter using staged native execution must supply a context even when
/// its invocation list is empty. Legacy leaves may omit this opt-in sidecar.
/// It is neither persisted separately nor used during recovery: the approved
/// publication intent and existing concrete provenance remain authoritative.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalChainNativeProjectionContext {
    /// Request that constructed the staged native session.
    pub request_id: [u8; 32],
    /// Digest of the exact canonical projection bytes.
    pub projection_hash: [u8; 32],
    /// Exactly one entry per consensus invocation in global sequence order.
    pub invocations: Vec<FinalChainNativeInvocationContext>,
    /// The single rewards/end-block phase of the same native session.
    pub rewards: FinalChainNativeRewardsContext,
    /// Lifecycle claims; checked against separately retained executor evidence.
    pub lifecycle: Vec<FinalChainLifecycleReceipt>,
}

/// Compares claims with separately retained trusted executor evidence.
pub(crate) fn validate_lifecycle_authority(
    context: &FinalChainNativeProjectionContext,
    authority: &FinalChainLifecycleAuthority,
    request_id: [u8; 32],
    epoch: u64,
    projection_hash: [u8; 32],
    transactions: &[(u32, [u8; 32])],
) -> Result<()> {
    ensure!(
        authority.request_id == request_id
            && authority.state_api_epoch == epoch
            && authority.projection_hash == projection_hash,
        "FINAL_CHAIN_NATIVE_AUTHORITY_BINDING_MISMATCH"
    );
    ensure!(
        authority.receipts.len() == transactions.len() && context.lifecycle == authority.receipts,
        "FINAL_CHAIN_NATIVE_AUTHORITY_RECEIPTS_MISMATCH"
    );
    for (receipt, (position, hash)) in authority.receipts.iter().zip(transactions) {
        ensure!(
            receipt.transaction_position == *position
                && receipt.transaction_hash == *hash
                && receipt.token != 0
                && receipt.event_count == receipt.events.len()
                && matches!(
                    receipt.events.last(),
                    Some(FinalChainLifecycleEvent::TransactionEnd { .. })
                ),
            "FINAL_CHAIN_NATIVE_AUTHORITY_TRANSACTION_MISMATCH"
        );
    }
    Ok(())
}

/// Prepare immutable bytes before the publication reservation. Defer codec
/// errors until the owner has checked the certificate and transaction bindings.
pub(crate) struct PreparedProjection<'a> {
    projection: &'a FinalChainConcreteStateProjection,
    encoding: Result<(Vec<u8>, [u8; 32])>,
}

impl<'a> PreparedProjection<'a> {
    pub(crate) fn new(projection: &'a FinalChainConcreteStateProjection) -> Self {
        Self {
            projection,
            encoding: Self::encode(projection),
        }
    }

    fn encode(projection: &FinalChainConcreteStateProjection) -> Result<(Vec<u8>, [u8; 32])> {
        let bytes = encode_concrete_state_projection(projection);
        ensure!(
            decode_concrete_state_projection(&bytes)? == *projection,
            "PRODUCTION_PUBLICATION_PROJECTION_CANONICAL"
        );
        let hash = concrete_projection_digest(projection.version, &bytes);
        Ok((bytes, hash))
    }

    pub(crate) fn projection(&self) -> &'a FinalChainConcreteStateProjection {
        self.projection
    }

    pub(crate) fn validate(
        self,
        context: &FinalChainNativeProjectionContext,
        authority: &FinalChainLifecycleAuthority,
        request_id: [u8; 32],
        epoch: u64,
        transactions: &[(u32, [u8; 32])],
    ) -> Result<(Vec<u8>, [u8; 32])> {
        let (bytes, hash) = self.encoding?;
        validate_lifecycle_authority(context, authority, request_id, epoch, hash, transactions)?;
        context.validate_binding_with_digest(request_id, self.projection, || hash)?;
        Ok((bytes, hash))
    }
}

impl FinalChainNativeProjectionContext {
    /// Validates projection binding and frame facts.
    ///
    /// The caller first validates projection lineage, then calls this method
    /// before semantic replay or persisting a commit intent. This does not validate kernel
    /// results or authenticate invocation-time ordinary account facts.
    pub(crate) fn validate_binding(
        &self,
        request_id: [u8; 32],
        projection: &FinalChainConcreteStateProjection,
    ) -> Result<()> {
        self.validate_binding_with_digest(request_id, projection, || {
            concrete_projection_digest(
                projection.version,
                &encode_concrete_state_projection(projection),
            )
        })
    }

    fn validate_binding_with_digest(
        &self,
        request_id: [u8; 32],
        projection: &FinalChainConcreteStateProjection,
        digest: impl FnOnce() -> [u8; 32],
    ) -> Result<()> {
        ensure!(
            self.request_id == request_id,
            "FINAL_CHAIN_NATIVE_CONTEXT_REQUEST_MISMATCH"
        );
        ensure!(
            self.projection_hash == digest(),
            "FINAL_CHAIN_NATIVE_CONTEXT_PROJECTION_MISMATCH"
        );
        let logical_states_match = match projection.version {
            FinalChainConcreteProjectionVersion::TrieRoots => self
                .lifecycle
                .iter()
                .all(|receipt| receipt.logical_state.is_none()),
            FinalChainConcreteProjectionVersion::LogicalEffects => {
                self.lifecycle.len() == projection.transaction_effects.len()
                    && self
                        .lifecycle
                        .iter()
                        .zip(&projection.transaction_effects)
                        .all(|(receipt, effect)| {
                            u64::from(receipt.transaction_position) == effect.index
                                && receipt.logical_state == Some(effect.intermediate_state)
                        })
            }
        };
        ensure!(
            logical_states_match,
            "FINAL_CHAIN_NATIVE_CONTEXT_LOGICAL_STATE_MISMATCH"
        );
        ensure!(
            self.invocations.len() == projection.invocations.len(),
            "FINAL_CHAIN_NATIVE_CONTEXT_COUNT_MISMATCH"
        );
        for (context, invocation) in self.invocations.iter().zip(&projection.invocations) {
            let request = &context.request;
            let call_type = match request.kind {
                FinalChainNativeCallKind::Call => 0,
                FinalChainNativeCallKind::CallCode => 1,
                FinalChainNativeCallKind::DelegateCall => 2,
                FinalChainNativeCallKind::StaticCall => 3,
            };
            ensure!(
                request.id.transaction.as_u32() as u64 == invocation.transaction_index
                    && request.id.sequence == invocation.sequence
                    && request.period.as_u64() == projection.post_transaction_state.period
                    && request.depth == invocation.depth
                    && call_type == invocation.call_type
                    && request.caller == invocation.caller
                    && request.contract == invocation.contract
                    && request.value.value() == &BigUint::from_bytes_be(&invocation.value)
                    && request.input == invocation.input
                    && request.supplied_gas.as_u64() == invocation.supplied_gas,
                "FINAL_CHAIN_NATIVE_CONTEXT_FRAME_MISMATCH"
            );
            ensure!(
                matches!(
                    request.contract,
                    crate::final_chain::DPOS_CONTRACT_ADDRESS
                        | crate::final_chain::SLASHING_CONTRACT_ADDRESS
                ) && request.has_valid_state_context(),
                "FINAL_CHAIN_NATIVE_CONTEXT_ADDRESS_UNSUPPORTED"
            );
            ensure!(
                request.kind != FinalChainNativeCallKind::StaticCall
                    || (request.is_static && request.value.is_zero()),
                "FINAL_CHAIN_NATIVE_CONTEXT_STATIC_MISMATCH"
            );
            ensure!(
                invocation.disposition != crate::concrete_state_projection::FINAL_CHAIN_CONCRETE_INVOCATION_PARENT_FRAME_REVERTED
                    || invocation.error.is_empty(),
                "FINAL_CHAIN_NATIVE_CONTEXT_DISPOSITION_MISMATCH"
            );
            validate_read_sets(&context.accounts, &context.raw_reads)?;
        }
        validate_read_sets(&self.rewards.accounts, &self.rewards.raw_reads)?;
        let lineage = validate_raw_lineage(self);
        #[cfg(feature = "synthetic-fixtures")]
        dispatch_lineage_diagnostic(
            &lineage,
            self,
            request_id,
            projection,
            std::env::var_os("RUSTAXA_NATIVE_LINEAGE_DIAGNOSTIC").as_deref()
                == Some(std::ffi::OsStr::new("invalid_signature_a")),
            &mut std::io::stderr().lock(),
        );
        lineage?;
        Ok(())
    }
}

/// Checks structural current-read evidence before any staged replay begins.
pub(crate) fn validate_read_sets(
    accounts: &[([u8; 20], FinalChainNativeAccount)],
    raw_reads: &[FinalChainNativeRawRead],
) -> Result<()> {
    let mut seen = BTreeSet::new();
    for (address, account) in accounts {
        ensure!(
            seen.insert(*address),
            "FINAL_CHAIN_NATIVE_CONTEXT_DUPLICATE_ACCOUNT"
        );
        ensure!(
            account.exists
                || (account.nonce == rustaxa_types::FinalChainNonce::zero()
                    && account.balance == num_bigint::BigInt::default()),
            "FINAL_CHAIN_NATIVE_CONTEXT_ABSENT_ACCOUNT_NONZERO"
        );
    }
    let mut seen = BTreeSet::new();
    for read in raw_reads {
        ensure!(
            matches!(
                read.address,
                crate::final_chain::DPOS_CONTRACT_ADDRESS
                    | crate::final_chain::SLASHING_CONTRACT_ADDRESS
            ),
            "FINAL_CHAIN_NATIVE_CONTEXT_RAW_ADDRESS_UNSUPPORTED"
        );
        ensure!(
            seen.insert((read.address, read.key)),
            "FINAL_CHAIN_NATIVE_CONTEXT_DUPLICATE_RAW_READ"
        );
    }
    Ok(())
}

type RawIdentity = ([u8; 20], rustaxa_types::concrete_state::ConcreteStorageKey);

/// The same ordered result feeds lineage and both storage checks.
#[derive(Default)]
pub(crate) struct LifecycleRawFold {
    pub transactions: BTreeMap<u32, LifecycleTransactionRaw>,
    pub final_values: BTreeMap<RawIdentity, Vec<u8>>,
    pub absent_accounts: BTreeSet<[u8; 20]>,
}

fn validate_raw_lineage(context: &FinalChainNativeProjectionContext) -> Result<()> {
    fold_lifecycle_raw(context).map(|_| ())
}

#[cfg(test)]
mod tests;
