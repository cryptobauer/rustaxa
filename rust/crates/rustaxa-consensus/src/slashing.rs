//! Deterministic slashing-proof planning for native PBFT vote admission.
//!
//! The planner owns the consensus-facing decision for double-vote proof
//! submission: it validates that two votes describe the same PBFT slot,
//! canonicalizes their hashes, builds the slashing contract calldata, and
//! tracks proofs already submitted by this node. PBFT admission resolves
//! configured submitter identities through the borrowed native FinalChain view;
//! gas pricing, transaction signing, and transaction-pool insertion remain
//! explicit external executor responsibilities.

use anyhow::{Result, anyhow, ensure};
use ethereum_types::{H160, H256, U256};
use rlp::{Rlp, RlpStream};
use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use tiny_keccak::{Hasher, Keccak};

const DOUBLE_VOTING_PROOF_FUNCTION: &str = "commitDoubleVotingProof(bytes,bytes)";
const DOUBLE_VOTING_GAS_LIMIT: u64 = 100_000;
const WORD_SIZE: usize = 32;
const SIGNATURE_SIZE: usize = 65;
const VRF_SORTITION_PROOF_SIZE: usize = 80;
const SLASHING_CONTRACT: [u8; 20] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xEE,
];

mod planner;
mod verification;
pub(crate) use verification::decoded_double_voting_proof_storage_key;
pub use verification::{
    LegacyDoubleVotingProofDecodeError, LegacyPbftVoteMetadata, LegacyVrfPbftSortition,
    VerifiedLegacyDoubleVotingProof, verify_legacy_double_voting_proof_call_data,
};
#[cfg(test)]
use verification::{legacy_pbft_vote_hash, recover_validator_address};

/// Account facts for a configured wallet that may submit a slashing proof.
///
/// The CXX application composition supplies these facts in configured wallet
/// order after reading the retained concrete-EVM FinalChain boundary. Fully
/// native callers may resolve the same facts from native FinalChain state. Rust
/// uses only the legacy funding rule, `balance != 0`, and returns the selected
/// wallet index to C++ for signing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlashingSubmitterFact {
    /// Stable index into the application-configured wallet sequence.
    pub wallet_index: usize,
    /// Latest FinalChain account nonce, or zero when the account is absent.
    pub nonce: U256,
    /// Latest FinalChain account balance, or zero when the account is absent.
    pub balance: U256,
}

/// Ordered application identity eligible to submit a planned slashing proof.
///
/// Fully native application composition supplies identities in configured
/// wallet order. Native PBFT admission borrows FinalChain to resolve addresses
/// in order until it finds the first funded submitter, then invokes the
/// deterministic planner. Missing accounts become zero-valued facts; a lookup
/// failure before selection aborts the composed admission call after the
/// already-committed vote transition, matching the former leaf executor
/// boundary's ordering. Wallets after the selected submitter are not queried.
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

/// Concurrency-safe service boundary for slashing proof planning.
///
/// Purpose:
/// - Own and serialize mutable slashing planning state for double-voting proofs.
/// - Preserve Rust-native planner behavior while exposing a narrow, CXX-free API.
///
/// Inputs:
/// - Runtime configuration captured at construction (`report_malicious_behaviour`,
///   `magnolia_activation_period`, cache sizes).
/// - Per-proof inputs (`DoubleVotingProofInput`) and executor outcomes.
///
/// Outputs:
/// - Pure slashing plans for bridge-adjacent callers.
/// - Submission reports that drive duplicate-cache mutation only after executor
///   insertion success.
///
/// Invariants:
/// - All mutable planner state lives in one shared `Mutex`, including duplicate
///   cache order for sequential report calls.
/// - Locking is strictly required for each public operation and lock poison
///   is surfaced as an actionable `Err`.
#[derive(Clone)]
pub struct SlashingProofService {
    planner: Arc<Mutex<SlashingProofPlanner>>,
}

impl SlashingProofService {
    /// Builds a shared service from planner configuration.
    ///
    /// Inputs:
    /// - `report_malicious_behaviour`: toggles whether any plan can be produced.
    /// - `magnolia_activation_period`: first eligible Vote-A period for planning.
    /// - `cache_max_size`: bounded proof-hash duplicate cache capacity.
    /// - `cache_delete_step`: number of oldest hashes to evict when over capacity.
    ///
    /// Outputs:
    /// - A cloneable service handle whose clones share planner state.
    ///
    /// Error behavior:
    /// - Invalid planner bounds are returned by `SlashingProofPlanner::new`.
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

/// Facts from two candidate PBFT votes needed to plan a slashing proof.
///
/// Hashes and RLP payloads are supplied by the C++ vote objects for now.
/// Period, round, and step are passed as plain scalar facts so Rust can make
/// the slot-equality decision without depending on C++ vote ownership.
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
    /// Returns the stable CXX executor status code.
    ///
    /// Code zero is the only executable effect. Non-zero codes preserve legacy
    /// decision precedence: disabled, coordinate mismatch, duplicate, no funded
    /// submitter, and pre-Magnolia respectively.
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

/// Rust decision returned for one double-vote proof attempt.
///
/// `should_submit` is false when reporting is disabled, vote A predates
/// Magnolia, the votes are for different PBFT slots, the proof hash was already
/// submitted, or no funded submitter exists. When it is true, `proof_hash` is
/// the canonical duplicate-cache key and `call_data` is the byte-for-byte
/// slashing contract call payload C++ should place into the transaction input.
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

/// Typed external transaction effect emitted by published PBFT conflicts.
///
/// Purpose:
/// - Carry the complete Rust-owned slashing decision to the signing and
///   transaction-insertion leaf executor without exposing raw vote evidence.
///
/// Invariants and edge behavior:
/// - `status == Planned` is the only executable effect.
/// - `proof_hash`, transaction fields, and calldata are copied from the
///   deterministic canonical plan after ordered FinalChain account lookup.
/// - Non-planned statuses remain effects so the boundary can observe why a
///   published conflict produced no transaction while receiving no evidence.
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

/// Typed Rust-owned classification for a slashing transaction executor report.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DoubleVotingProofSubmissionPlan {
    pub status: DoubleVotingProofSubmissionStatus,
    pub submitted: bool,
    pub mark_inserted: bool,
}

/// Double-voting proof planner with a bounded submitted-proof cache.
///
/// Magnolia activation is immutable bootstrap configuration. The cache mirrors
/// the legacy `ExpirationCache` shape: insertion is FIFO and when the size
/// exceeds `max_submitted_proofs`, `delete_step` oldest entries are evicted.
/// Proofs are marked submitted only after C++ successfully inserts the generated
/// transaction, matching the legacy side-effect ordering.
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

fn keccak256(data: &[u8]) -> H256 {
    let mut out = [0u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(data);
    hasher.finalize(&mut out);
    H256(out)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "slashing/malformed_tests.rs"]
mod malformed_tests;
