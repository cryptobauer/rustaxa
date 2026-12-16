//! Immutable inputs for ordered execution before PBFT votes.
//!
//! Input construction checks structure and identity. It grants no execution,
//! vote, storage or publication authority.

#[cfg(test)]
pub(crate) mod fixtures;
mod ordering;
mod snapshot;
mod verified;

#[derive(Default)]
pub(crate) struct SignedSources<'a> {
    pub(crate) previous: Option<&'a VerifiedBatch>,
    pub(crate) admitted: Option<&'a crate::transaction::admission::AdmittedTransactions>,
}

pub(crate) use verified::{PreviousTransactions, VerifiedBatch};

pub(crate) use ordering::order_finalized_transactions;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use anyhow::{Result, ensure};
use ethereum_types::H256;
use rlp::{Rlp, RlpStream};
use rustaxa_types::{
    FinalChainBlockNumber, LegacyTransactionEnvelope,
    codec::rlp::{dag::DagBlockRlp, pbft::SignedPbftBlockRlp},
    concrete_state::ConcreteStateIdentity,
    dag::DagBlock,
    evm_correction::CorrectionStage,
    pbft::{PbftBlockLink, PbftBlockMetadata},
};
use tiny_keccak::{Hasher, Keccak};

use crate::dag::DagSyncBlockRlp;

/// One network's immutable correction schedule and complete configuration hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PbftExecutionSchedule {
    chain_id: u64,
    genesis: [u8; 32],
    configuration: [u8; 32],
    activation: Option<FinalChainBlockNumber>,
}

impl PbftExecutionSchedule {
    /// The activation period is inclusive. A missing activation keeps historical rules.
    pub fn new(
        chain_id: u64,
        genesis: [u8; 32],
        configuration: [u8; 32],
        activation: Option<FinalChainBlockNumber>,
    ) -> Self {
        Self {
            chain_id,
            genesis,
            configuration,
            activation,
        }
    }
    pub fn correction_stage(&self, period: FinalChainBlockNumber) -> CorrectionStage {
        if self.activation.is_some_and(|boundary| period >= boundary) {
            CorrectionStage::SlashingHardError
        } else {
            CorrectionStage::Historical
        }
    }
    pub fn requires_validation(&self, period: FinalChainBlockNumber) -> bool {
        self.correction_stage(period) == CorrectionStage::SlashingHardError
    }
    pub fn genesis(&self) -> [u8; 32] {
        self.genesis
    }
    pub fn chain_id(&self) -> u64 {
        self.chain_id
    }
    pub fn activation_period(&self) -> Option<FinalChainBlockNumber> {
        self.activation
    }
    pub fn digest(&self) -> [u8; 32] {
        let mut out = RlpStream::new_list(6);
        out.append(&b"rustaxa-pbft-execution-schedule".as_slice())
            .append(&1_u8)
            .append(&self.chain_id)
            .append(&self.genesis.as_slice())
            .append(&self.configuration.as_slice());
        out.begin_list(usize::from(self.activation.is_some()));
        if let Some(period) = self.activation {
            out.append(&period.as_u64());
        }
        hash(&out.out())
    }
    /// The caller reads `enrolled` from the qualified paired application store.
    pub fn verify_enrollment(&self, enrolled: Option<[u8; 32]>) -> Result<()> {
        ensure!(
            self.activation.is_none() || enrolled.is_some(),
            "PBFT_EXECUTION_SCHEDULE_NOT_ENROLLED"
        );
        if let Some(enrolled) = enrolled {
            ensure!(
                self.activation.is_some() && enrolled == self.digest(),
                "PBFT_EXECUTION_SCHEDULE_MISMATCH"
            );
        }
        Ok(())
    }
}

/// Instruction rules are independent of the correction stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PbftInstructionPhase {
    Californicum,
    Ficus,
    Cacti,
}

/// Facts acquired from one qualified application/state owner.
/// These values are not network claims or a state proof.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PbftExecutionContextFacts {
    pub schedule: PbftExecutionSchedule,
    pub period: FinalChainBlockNumber,
    pub previous_pbft_hash: [u8; 32],
    pub prior: ConcreteStateIdentity,
    pub native_prior_digest: [u8; 32],
    pub delayed: ConcreteStateIdentity,
    pub concrete_provenance_digest: [u8; 32],
    pub concrete_generation: u64,
    pub owner_generation: u64,
    pub state_api_epoch: u64,
    pub instruction_phase: PbftInstructionPhase,
    pub cornus: bool,
    pub author: [u8; 20],
    pub timestamp: u64,
    pub gas_limit: u64,
    pub system_policy_digest: [u8; 32],
}

/// Immutable context shared by execution, voting and finalization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PbftExecutionContext {
    facts: PbftExecutionContextFacts,
    digest: [u8; 32],
}

impl PbftExecutionContext {
    /// Checks predecessor and epoch before binding supplied facts.
    /// Authentication and completion rechecks remain application owner duties.
    pub fn new(facts: PbftExecutionContextFacts) -> Result<Self> {
        ensure!(
            facts.prior.period.checked_next() == Some(facts.period),
            "PBFT_EXECUTION_PRIOR_PERIOD_MISMATCH"
        );
        ensure!(
            facts.delayed.period <= facts.prior.period,
            "PBFT_EXECUTION_DELAYED_PERIOD_MISMATCH"
        );
        ensure!(facts.state_api_epoch != 0, "PBFT_EXECUTION_EPOCH_MISSING");
        let mut out = RlpStream::new_list(19);
        out.append(&b"rustaxa-pbft-execution-context".as_slice())
            .append(&1_u8)
            .append(&facts.schedule.digest().as_slice())
            .append(&facts.period.as_u64())
            .append(&facts.previous_pbft_hash.as_slice());
        identity(&mut out, facts.prior);
        out.append(&facts.native_prior_digest.as_slice());
        identity(&mut out, facts.delayed);
        out.append(&facts.concrete_provenance_digest.as_slice())
            .append(&facts.concrete_generation)
            .append(&facts.owner_generation)
            .append(&facts.state_api_epoch)
            .append(&match facts.instruction_phase {
                PbftInstructionPhase::Californicum => 0_u8,
                PbftInstructionPhase::Ficus => 1,
                PbftInstructionPhase::Cacti => 2,
            })
            .append(&stage_tag(facts.schedule.correction_stage(facts.period)))
            .append(&u8::from(facts.cornus))
            .append(&facts.author.as_slice())
            .append(&facts.timestamp)
            .append(&facts.gas_limit)
            .append(&facts.system_policy_digest.as_slice());
        let digest = hash(&out.out());
        Ok(Self { facts, digest })
    }
    pub fn facts(&self) -> &PbftExecutionContextFacts {
        &self.facts
    }
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }
    pub fn correction_stage(&self) -> CorrectionStage {
        self.facts.schedule.correction_stage(self.facts.period)
    }
}

/// One lookup against the native predecessor. Finalized exclusions must come
/// from durable finalized transaction metadata, never a network supplied flag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PbftExecutionTransactionLookup {
    Included {
        hash: H256,
        rlp: Vec<u8>,
    },
    Finalized {
        hash: H256,
        period: FinalChainBlockNumber,
        location_rlp: Vec<u8>,
    },
    Missing {
        hash: H256,
    },
}
impl PbftExecutionTransactionLookup {
    fn hash(&self) -> H256 {
        match self {
            Self::Included { hash, .. } | Self::Finalized { hash, .. } | Self::Missing { hash } => {
                *hash
            }
        }
    }
}

/// Local capacity bounds. Exhaustion means unavailable, not invalidity.
#[derive(Clone, Copy, Debug)]
pub struct PbftExecutionInputLimits {
    pub maximum_bytes: u64,
    pub maximum_transactions: u64,
    pub maximum_dag_blocks: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PbftExecutionInputError {
    MissingTransaction(H256),
    LocalLimit,
    InvalidStructure(String),
}

impl std::fmt::Display for PbftExecutionInputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for PbftExecutionInputError {}

/// Canonical bytes retained through voting and certified finalization.
#[derive(Clone, Debug)]
pub struct PbftExecutionSnapshot {
    block_rlp: Vec<u8>,
    link: PbftBlockLink,
    metadata: PbftBlockMetadata,
    dag: Vec<DagSyncBlockRlp>,
    transactions: Arc<Vec<LegacyTransactionEnvelope>>,
    finalized: Vec<(H256, FinalChainBlockNumber, Vec<u8>)>,
    reward_votes: Vec<Vec<u8>>,
    context_digest: [u8; 32],
    digest: [u8; 32],
}

#[derive(Debug)]
struct MissingInput(H256);
impl std::fmt::Display for MissingInput {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "missing candidate transaction {}", self.0)
    }
}
impl std::error::Error for MissingInput {}

/// Immutable inputs for read-only execution.
#[derive(Clone, Debug)]
pub struct PbftExecutionRequest {
    snapshot: Arc<PbftExecutionSnapshot>,
    context: PbftExecutionContext,
    digest: [u8; 32],
}
impl PbftExecutionRequest {
    pub fn new(
        snapshot: Arc<PbftExecutionSnapshot>,
        context: PbftExecutionContext,
    ) -> Result<Self> {
        ensure!(
            snapshot.context_digest == context.digest
                && snapshot.link.period == context.facts.period.as_u64()
                && snapshot.link.prev_block_hash.0 == context.facts.previous_pbft_hash
                && snapshot.metadata.author.0 == context.facts.author
                && snapshot.metadata.timestamp == context.facts.timestamp,
            "PBFT_EXECUTION_REQUEST_CONTEXT_MISMATCH"
        );
        let mut out = RlpStream::new_list(4);
        out.append(&b"rustaxa-pbft-execution-request".as_slice())
            .append(&1_u8)
            .append(&snapshot.digest.as_slice())
            .append(&context.digest.as_slice());
        let digest = hash(&out.out());
        Ok(Self {
            snapshot,
            context,
            digest,
        })
    }
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }
    pub fn context(&self) -> &PbftExecutionContext {
        &self.context
    }
    pub fn snapshot(&self) -> &Arc<PbftExecutionSnapshot> {
        &self.snapshot
    }
}

/// Deterministic attempt failure. Local state errors never use this type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PbftExecutionHardError {
    MalformedNestedSlashingProof(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PbftExecutionUnavailable {
    ExecutorUnavailable,
    PredecessorUnavailable,
    StateChanged,
    DelayedStateUnavailable,
    UnsupportedRules,
    LocalLimit,
}

/// Execution facts from the application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PbftExecutionValidation {
    Valid {
        request_digest: [u8; 32],
        executed_transactions: u64,
        system_transactions: Vec<Vec<u8>>,
        results_digest: [u8; 32],
    },
    Invalid {
        request_digest: [u8; 32],
        transaction_position: u64,
        native_sequence: Option<u64>,
        cause: PbftExecutionHardError,
    },
    Unavailable {
        request_digest: [u8; 32],
        reason: PbftExecutionUnavailable,
    },
}

/// Consensus-owned execution evidence retaining exact immutable input bytes.
#[derive(Clone, Debug)]
pub struct ValidatedPbftExecution {
    request: Arc<PbftExecutionRequest>,
    system_transactions: Vec<Vec<u8>>,
    results_digest: [u8; 32],
}
impl ValidatedPbftExecution {
    pub(crate) fn from_report(
        request: Arc<PbftExecutionRequest>,
        report: PbftExecutionValidation,
    ) -> Result<Option<Self>> {
        match report {
            PbftExecutionValidation::Valid {
                request_digest,
                executed_transactions,
                system_transactions,
                results_digest,
            } => {
                let count = (request.snapshot.transactions.len() as u64)
                    .checked_add(system_transactions.len() as u64);
                ensure!(
                    request_digest == request.digest && count == Some(executed_transactions),
                    "PBFT_EXECUTION_REPORT_BINDING_MISMATCH"
                );
                for transaction in &system_transactions {
                    exact_rlp(transaction)?;
                    LegacyTransactionEnvelope::decode_system(transaction)?;
                }
                Ok(Some(Self {
                    request,
                    system_transactions,
                    results_digest,
                }))
            }
            PbftExecutionValidation::Invalid { request_digest, .. }
            | PbftExecutionValidation::Unavailable { request_digest, .. } => {
                ensure!(
                    request_digest == request.digest,
                    "PBFT_EXECUTION_REPORT_BINDING_MISMATCH"
                );
                Ok(None)
            }
        }
    }
    pub fn request(&self) -> &Arc<PbftExecutionRequest> {
        &self.request
    }
    pub fn system_transactions(&self) -> &[Vec<u8>] {
        &self.system_transactions
    }
    pub fn results_digest(&self) -> [u8; 32] {
        self.results_digest
    }
    /// Compares request digests. Callers must check separately that the execution context
    /// is still current.
    pub fn matches(&self, request: &PbftExecutionRequest) -> bool {
        self.request.digest == request.digest
    }
}

fn hash(bytes: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    let mut hasher = Keccak::v256();
    hasher.update(bytes);
    hasher.finalize(&mut out);
    out
}
fn identity(out: &mut RlpStream, value: ConcreteStateIdentity) {
    out.begin_list(2)
        .append(&value.period.as_u64())
        .append(&value.state_root.as_slice());
}
fn stage_tag(stage: CorrectionStage) -> u8 {
    match stage {
        CorrectionStage::Historical => 0,
        CorrectionStage::TransientRollback => 1,
        CorrectionStage::SingleSelfDestructRefund => 2,
        CorrectionStage::CheckedReturnDataCopy => 3,
        CorrectionStage::BoundedFalconAbi => 4,
        CorrectionStage::SlashingHardError => 5,
    }
}
fn exact_rlp(bytes: &[u8]) -> Result<()> {
    ensure!(
        Rlp::new(bytes).payload_info()?.total() == bytes.len(),
        "PBFT_EXECUTION_TRAILING_RLP"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
