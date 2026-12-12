//! Plans a double-voting proof from a reported conflict and tracks accepted submissions.
//! The planner compares vote coordinates. Contract verification separately checks the
//! signed choices and signer.

use anyhow::{Result, anyhow, ensure};
use ethereum_types::{H160, H256, U256};
use rlp::{Rlp, RlpStream};
use rustaxa_types::keccak256;
use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};

const DOUBLE_VOTING_PROOF_FUNCTION: &str = "commitDoubleVotingProof(bytes,bytes)";
const DOUBLE_VOTING_GAS_LIMIT: u64 = 100_000;
const WORD_SIZE: usize = 32;
const SIGNATURE_SIZE: usize = 65;
const VRF_SORTITION_PROOF_SIZE: usize = 80;
const SLASHING_CONTRACT: [u8; 20] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xEE,
];

mod planner;
mod transaction;
mod verification;
#[cfg(test)]
pub(crate) use transaction::legacy_slashing_signature_v;
#[cfg(test)]
use verification::legacy_pbft_vote_hash;
pub use verification::{
    LegacyDoubleVotingProofDecodeError, LegacyPbftVoteMetadata, LegacyVrfPbftSortition,
    VerifiedLegacyDoubleVotingProof, verify_legacy_double_voting_proof_call_data,
};
pub(crate) use verification::{
    decode_legacy_pbft_vote, decoded_double_voting_proof_storage_key, recover_validator_address,
};

/// Supply accounts in configured wallet order. The first nonzero balance selects the
/// submitter for signing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlashingSubmitterFact {
    /// Stable index into the application-configured wallet sequence.
    pub wallet_index: usize,
    /// Latest FinalChain account nonce, or zero when the account is absent.
    pub nonce: U256,
    /// Latest FinalChain account balance, or zero when the account is absent.
    pub balance: U256,
}

/// Supply wallet identities in configured order. Account lookup stops at the first nonzero
/// balance. A lookup can fail after the vote transition has committed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SlashingSubmitterIdentity {
    /// Stable index into the application-owned signing wallet sequence.
    pub wallet_index: usize,
    /// Canonical account address whose latest nonce and balance are sampled.
    pub address: [u8; 20],
    /// Concrete-EVM nonce supplied for live admission; zero during bootstrap.
    pub nonce: U256,
    /// Concrete-EVM balance supplied for live admission; zero during bootstrap.
    pub balance: U256,
}

/// Clones serialize proof planning and submission reports through the same bounded
/// duplicate cache.
#[derive(Clone)]
pub struct SlashingProofService {
    planner: Arc<Mutex<SlashingProofPlanner>>,
}

impl SlashingProofService {
    /// The activation period applies to the first vote. Invalid cache bounds prevent
    /// construction.
    pub fn new(
        report_malicious_behaviour: bool,
        magnolia_activation_period: u64,
        cache_max_size: usize,
        cache_delete_step: usize,
    ) -> Result<Self> {
        Ok(Self {
            planner: Arc::new(Mutex::new(SlashingProofPlanner::new(
                report_malicious_behaviour,
                magnolia_activation_period,
                cache_max_size,
                cache_delete_step,
            )?)),
        })
    }

    /// Returns a new double-voting plan under service-level planner locking.
    ///
    /// The lock is acquired once per call and released immediately after planning.
    /// Lock poisoning returns an error instead of panicking so callers can decide
    /// on caller-visible recovery behavior.
    pub fn plan_double_voting_proof(
        &self,
        input: DoubleVotingProofInput,
    ) -> Result<DoubleVotingProofPlan> {
        let planner = self.planner.lock().map_err(|_| {
            anyhow!("SLASHING_PROOF_SERVICE_PLAN_DOUBLE_VOTING_PROOF_LOCK_POISONED")
        })?;
        Ok(planner.plan_double_voting_proof(input))
    }

    /// Reports executor insertion and updates shared duplicate-cache state.
    ///
    /// `transaction_inserted` must be true only when the upstream executor
    /// accepted transaction insertion. On false, the proof hash is left in cache
    /// state unchanged and remains eligible for retry attempts.
    pub fn report_double_voting_proof_submission(
        &self,
        proof_hash: H256,
        transaction_inserted: bool,
    ) -> Result<DoubleVotingProofSubmissionPlan> {
        Ok(self
            .planner
            .lock()
            .map_err(|_| {
                anyhow!(
                    "SLASHING_PROOF_SERVICE_REPORT_DOUBLE_VOTING_PROOF_SUBMISSION_LOCK_POISONED"
                )
            })?
            .report_double_voting_proof_submission(proof_hash, transaction_inserted))
    }
}

/// Supply each vote's canonical hash, unweighted signed bytes and matching period, round
/// and step.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DoubleVotingProofInput {
    pub vote_a_hash: H256,
    pub vote_b_hash: H256,
    pub vote_a_period: u64,
    pub vote_b_period: u64,
    pub vote_a_round: u64,
    pub vote_b_round: u64,
    pub vote_a_step: u64,
    pub vote_b_step: u64,
    pub vote_a_rlp: Vec<u8>,
    pub vote_b_rlp: Vec<u8>,
    pub submitters: Vec<SlashingSubmitterFact>,
}

/// Expected result code for a double-voting proof planning attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DoubleVotingProofPlanStatus {
    Planned,
    Disabled,
    /// Vote A predates the configured Magnolia activation period. The legacy
    /// manager gates submission on vote A only and permits the activation
    /// period itself.
    BeforeMagnoliaActivation,
    MismatchedVoteCoordinates,
    DuplicateProof,
    NoFundedSubmitter,
}

impl DoubleVotingProofPlanStatus {
    /// Only code zero authorizes submission.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Planned => 0,
            Self::Disabled => 1,
            Self::MismatchedVoteCoordinates => 2,
            Self::DuplicateProof => 3,
            Self::NoFundedSubmitter => 4,
            Self::BeforeMagnoliaActivation => 5,
        }
    }
}

/// Result code after the transaction executor reports a planned slashing proof
/// insertion attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DoubleVotingProofSubmissionStatus {
    /// The transaction executor accepted the planned transaction and Rust
    /// inserted the proof hash into duplicate protection.
    Accepted,
    /// The transaction executor rejected the planned transaction; Rust leaves
    /// duplicate protection unchanged so a later attempt may retry.
    RejectedByExecutor,
    /// The executor reported acceptance for a proof already present in duplicate
    /// protection. This is treated as not submitted because no new transaction
    /// should be counted.
    DuplicateProof,
}

/// When `should_submit` is set, use `proof_hash` for duplicate detection and `call_data` as
/// the transaction input.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DoubleVotingProofPlan {
    pub status: DoubleVotingProofPlanStatus,
    pub should_submit: bool,
    pub proof_hash: H256,
    pub contract_address: [u8; 20],
    pub value: U256,
    pub gas_limit: u64,
    pub call_data: Vec<u8>,
    pub wallet_index: usize,
    pub nonce: U256,
}

/// Only `Planned` permits signing and submission. Other statuses preserve the reason that
/// no transaction can be sent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlashingTransactionEffect {
    /// Deterministic planner status; only `Planned` is executable.
    pub status: DoubleVotingProofPlanStatus,
    /// Canonical order-independent duplicate-suppression key.
    pub proof_hash: H256,
    /// Stable configured signing-wallet index selected by account order.
    pub wallet_index: usize,
    /// Latest nonce for the selected wallet, or zero for a non-planned effect.
    pub nonce: U256,
    /// Fixed slashing precompile/contract address.
    pub contract_address: [u8; 20],
    /// Transaction value, currently always zero.
    pub value: U256,
    /// Canonical slashing transaction gas limit.
    pub gas_limit: u64,
    /// Canonical `commitDoubleVotingProof(bytes,bytes)` ABI calldata.
    pub call_data: Vec<u8>,
}

impl From<DoubleVotingProofPlan> for SlashingTransactionEffect {
    fn from(plan: DoubleVotingProofPlan) -> Self {
        Self {
            status: plan.status,
            proof_hash: plan.proof_hash,
            wallet_index: plan.wallet_index,
            nonce: plan.nonce,
            contract_address: plan.contract_address,
            value: plan.value,
            gas_limit: plan.gas_limit,
            call_data: plan.call_data,
        }
    }
}

/// Typed classification for a slashing transaction executor report.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DoubleVotingProofSubmissionPlan {
    pub status: DoubleVotingProofSubmissionStatus,
    pub submitted: bool,
    pub mark_inserted: bool,
}

/// The cache records a proof only after transaction insertion succeeds. When capacity is
/// exceeded, the oldest entries are removed in insertion order.
pub struct SlashingProofPlanner {
    report_malicious_behaviour: bool,
    magnolia_activation_period: u64,
    submitted_proofs: HashSet<H256>,
    submitted_order: VecDeque<H256>,
    max_submitted_proofs: usize,
    delete_step: usize,
}

impl DoubleVotingProofPlan {
    fn not_submitted(status: DoubleVotingProofPlanStatus) -> Self {
        Self {
            status,
            should_submit: false,
            proof_hash: H256::zero(),
            contract_address: SLASHING_CONTRACT,
            value: U256::zero(),
            gas_limit: DOUBLE_VOTING_GAS_LIMIT,
            call_data: Vec::new(),
            wallet_index: 0,
            nonce: U256::zero(),
        }
    }
}

fn same_pbft_slot(input: &DoubleVotingProofInput) -> bool {
    input.vote_a_period == input.vote_b_period
        && input.vote_a_round == input.vote_b_round
        && input.vote_a_step == input.vote_b_step
}

/// Native contract key; the manager's RLP proof identity below is separate.
fn double_voting_proof_storage_key(vote_a_hash: H256, vote_b_hash: H256) -> H256 {
    let (first, second) = if vote_a_hash < vote_b_hash {
        (vote_a_hash, vote_b_hash)
    } else {
        (vote_b_hash, vote_a_hash)
    };
    let mut bytes = [0; 65];
    bytes[0] = 1;
    bytes[1..33].copy_from_slice(first.as_bytes());
    bytes[33..].copy_from_slice(second.as_bytes());
    keccak256(&bytes)
}

fn double_voting_proof_hash(vote_a_hash: H256, vote_b_hash: H256) -> H256 {
    let (first, second) = if vote_a_hash < vote_b_hash {
        (vote_a_hash, vote_b_hash)
    } else {
        (vote_b_hash, vote_a_hash)
    };

    let mut stream = RlpStream::new_list(2);
    stream.append(&first);
    stream.append(&second);
    keccak256(&stream.out())
}

pub(crate) fn commit_double_voting_proof_call_data(
    vote_a_rlp: &[u8],
    vote_b_rlp: &[u8],
) -> Vec<u8> {
    let tail_a = solidity_bytes(vote_a_rlp);
    let tail_b = solidity_bytes(vote_b_rlp);
    let offset_a = WORD_SIZE * 2;
    let offset_b = offset_a + tail_a.len();

    let mut out = function_selector(DOUBLE_VOTING_PROOF_FUNCTION).to_vec();
    out.extend_from_slice(&u256_word(offset_a));
    out.extend_from_slice(&u256_word(offset_b));
    out.extend_from_slice(&tail_a);
    out.extend_from_slice(&tail_b);
    out
}

fn solidity_bytes(value: &[u8]) -> Vec<u8> {
    let mut out = u256_word(value.len()).to_vec();
    out.extend_from_slice(value);
    let padding = WORD_SIZE - (value.len() % WORD_SIZE);
    out.extend(std::iter::repeat_n(0, padding));
    out
}

fn function_selector(function: &str) -> [u8; 4] {
    let hash = keccak256(function.as_bytes());
    [hash[0], hash[1], hash[2], hash[3]]
}

fn u256_word(value: usize) -> [u8; WORD_SIZE] {
    U256::from(value).to_big_endian()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "slashing/malformed_tests.rs"]
mod malformed_tests;
