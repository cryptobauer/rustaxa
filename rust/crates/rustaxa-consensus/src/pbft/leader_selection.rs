//! Native cross-sibling PBFT leader selection.
//!
//! Leader selection snapshots proposal votes together with proposed-block and
//! finalized-chain membership, releases every native lock while composed
//! FinalChain/DAG validation runs, then rebuilds and fingerprints the same state
//! before publishing proposed-block validity. This module owns that complete
//! stale-safe task. The PBFT manager serialization domain protects finalized
//! membership writes while the sibling locks protect their live state; CXX
//! adapters only convert owned inputs and outputs.

use crate::{
    FinalChain,
    dag_transaction_service::DagTransactionService,
    pbft_manager::{
        PbftManagerBlockValidationAction, PbftManagerLeaderBlockValidationStatus,
        PbftManagerLeaderCandidateInputFact, PbftManagerLeaderSelectionStatus,
        plan_pbft_manager_leader_candidates,
    },
    pbft_service::{self, PbftProposedBlockAdmissionRequest, PbftService},
    pbft_vote_storage::PbftVoteStorageRecord,
    pbft_vote_validation::inspect_canonical_pbft_vote,
    proposed_blocks::{ProposedBlockEntry, ProposedBlocks},
    verified_votes::PbftVoteType,
};
use anyhow::{Result, anyhow};
use ethereum_types::H256;
use rustaxa_vdf::vrf;
use std::collections::{BTreeMap, BTreeSet};
use tiny_keccak::{Hasher, Keccak};

mod snapshot;

#[cfg(test)]
use snapshot::keccak256;
use snapshot::{build_leader_selection_snapshot, validate_reports};

/// Stable outcome of a native PBFT leader-selection task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PbftLeaderSelectionStatus {
    /// A snapshot is ready or a leader was selected.
    Selected,
    /// No proposal votes exist for the requested period and round.
    NoCandidates,
    /// Candidates exist but none is eligible after validation.
    NoEligible,
    /// Native state changed while the external validator was running.
    StaleSnapshot,
    /// The external report set or native planner output is invalid.
    InvalidValidationReport,
}

impl PbftLeaderSelectionStatus {
    /// Returns the stable CXX status code.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Typed external validation status for one prepared candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PbftLeaderCandidateValidationStatus {
    /// The retained external validator accepted the proposed block.
    Validated,
    /// The retained external validator rejected the proposed block.
    Rejected,
    /// The CXX adapter received an unknown status code.
    Invalid,
}

/// Owned proposal-vote and proposed-block facts captured before validation.
///
/// Candidate payloads remain valid after native locks are released. Every
/// field except the derived `needs_external_validation` flag participates in
/// the enclosing snapshot fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PbftLeaderCandidateSnapshot {
    /// Canonical proposal-vote hash.
    pub vote_hash: H256,
    /// Block hash named by the proposal vote.
    pub block_hash: H256,
    /// Retained weighted proposal-vote payload.
    pub vote_record: PbftVoteStorageRecord,
    /// Whether the proposed-block owner contains the block.
    pub proposed_block_found: bool,
    /// Whether the proposed block was already marked valid.
    pub proposed_block_is_valid: bool,
    /// Canonical proposed-block RLP, or empty when absent.
    pub proposed_block_rlp: Vec<u8>,
    /// Proposed block pivot hash, or zero when absent.
    pub pivot_hash: H256,
    /// Whether finalized PBFT storage already contains the block.
    pub block_in_chain: bool,
    /// Whether the retained C++ validator must inspect this candidate.
    pub needs_external_validation: bool,
}

/// Coherent candidate snapshot prepared for unlocked external validation.
///
/// Candidates are proposal-step votes for exactly `period` and `round`, sorted
/// by vote hash. `snapshot_fingerprint` binds their payloads, proposal state,
/// and finalized-chain membership so finish can reject stale work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PbftLeaderSelectionSnapshot {
    /// Snapshot status; ready snapshots use `Selected`.
    pub status: PbftLeaderSelectionStatus,
    /// Stable diagnostic string.
    pub error_code: String,
    /// Requested PBFT period.
    pub period: u64,
    /// Requested PBFT round.
    pub round: u64,
    /// V1 content fingerprint used for stale revalidation.
    pub snapshot_fingerprint: [u8; 32],
    /// Owned candidate payloads in deterministic vote-hash order.
    pub candidates: Vec<PbftLeaderCandidateSnapshot>,
}

/// External validation report for one candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PbftLeaderCandidateValidation {
    /// Vote identity from the prepared snapshot.
    pub vote_hash: H256,
    /// Block identity from the prepared snapshot.
    pub block_hash: H256,
    /// Typed external validation outcome.
    pub status: PbftLeaderCandidateValidationStatus,
}

/// Finish request bound to one exact prepared snapshot.
///
/// Finish requires exactly one report for each candidate whose snapshot asked
/// for external validation and no reports for any other candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PbftLeaderSelectionFinishRequest {
    /// Prepared PBFT period.
    pub period: u64,
    /// Prepared PBFT round.
    pub round: u64,
    /// Prepared V1 snapshot fingerprint.
    pub snapshot_fingerprint: [u8; 32],
    /// Exact external validation report set.
    pub validations: Vec<PbftLeaderCandidateValidation>,
}

/// Policy input for one complete authoritative leader-selection operation.
///
/// The period and round select already-verified proposal votes. Gas and
/// hardfork policy configure canonical proposed-block validation after the
/// native snapshot releases its locks. The operation returns typed empty,
/// ineligible, or stale results; malformed payloads, storage failures, and
/// non-terminal validation contracts are errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PbftComposedLeaderSelectionRequest {
    /// Requested PBFT period.
    pub period: u64,
    /// Requested PBFT round.
    pub round: u64,
    /// Gas limit used by DAG preparation.
    pub pbft_gas_limit: u64,
    /// Whether the active hardfork requires decodable block extra-data.
    pub extra_data_required: bool,
    /// Whether a local pillar anchor is required.
    pub pillar_block_required: bool,
}

/// Owned result of finishing one leader selection.
///
/// Selected results own the weighted vote and canonical block payload. Every
/// other status returns empty payloads and publishes no proposed-block validity
/// unless the native planner had already validated the complete command set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PbftLeaderSelectionResult {
    /// Terminal selection status.
    pub status: PbftLeaderSelectionStatus,
    /// Stable diagnostic string.
    pub error_code: String,
    /// Whether a leader payload is present.
    pub selected: bool,
    /// Selected weighted vote, or an empty record.
    pub selected_vote: PbftVoteStorageRecord,
    /// Selected canonical proposed-block RLP, or empty.
    pub selected_block_rlp: Vec<u8>,
}

impl PbftService {
    /// Prepares one coherent leader-selection snapshot.
    ///
    /// The task acquires the PBFT manager serialization domain before verified
    /// votes, proposed blocks, and PBFT chain state. The manager domain
    /// serializes finalized-membership storage writes while the sibling locks
    /// protect their live state. All guards are held while the task builds the
    /// candidate snapshot and V1 fingerprint, and released before callers run
    /// external validation. Manager-lock poison follows the manager service's
    /// invariant panic policy; sibling-lock poison is returned as an
    /// operational error. No state is mutated.
    pub fn prepare_leader_selection(
        &self,
        period: u64,
        round: u64,
    ) -> Result<PbftLeaderSelectionSnapshot> {
        let _manager = self.manager_state();
        let votes = self.verified_votes();
        let runtime = votes.lock()?;
        let proposed = self
            .proposed_blocks()
            .read()
            .map_err(|_| anyhow!("PBFT_SERVICE_PROPOSED_BLOCKS_LOCK_POISONED"))?;
        let _chain = self
            .chain()
            .read()
            .map_err(|_| anyhow!("PBFT_SERVICE_CHAIN_LOCK_POISONED"))?;
        build_leader_selection_snapshot(self, &runtime, &proposed, period, round)
    }

    /// Revalidates and finishes one prepared leader selection.
    ///
    /// The task reacquires the manager, verified-votes, proposed-blocks, then
    /// PBFT-chain domains, rebuilds the complete fingerprint, validates the
    /// exact external report set, invokes the native leader planner, and
    /// prevalidates every selected identity and mark-valid command before
    /// publishing any validity change. Stale or malformed input returns a
    /// typed non-selected result.
    pub fn finish_leader_selection(
        &self,
        request: PbftLeaderSelectionFinishRequest,
    ) -> Result<PbftLeaderSelectionResult> {
        self.finish_leader_selection_with_policy(request, true)
    }

    fn finish_leader_selection_with_policy(
        &self,
        request: PbftLeaderSelectionFinishRequest,
        publish_validity: bool,
    ) -> Result<PbftLeaderSelectionResult> {
        let _manager = self.manager_state();
        let votes = self.verified_votes();
        let runtime = votes.lock()?;
        let mut proposed = self
            .proposed_blocks()
            .write()
            .map_err(|_| anyhow!("PBFT_SERVICE_PROPOSED_BLOCKS_LOCK_POISONED"))?;
        let _chain = self
            .chain()
            .read()
            .map_err(|_| anyhow!("PBFT_SERVICE_CHAIN_LOCK_POISONED"))?;
        let snapshot = build_leader_selection_snapshot(
            self,
            &runtime,
            &proposed,
            request.period,
            request.round,
        )?;
        if snapshot.snapshot_fingerprint != request.snapshot_fingerprint {
            return Ok(empty_result(
                PbftLeaderSelectionStatus::StaleSnapshot,
                "PBFT_LEADER_SELECTION_STALE_SNAPSHOT",
            ));
        }

        let validations = match validate_reports(&snapshot.candidates, request.validations) {
            Ok(validations) => validations,
            Err(()) => {
                return Ok(empty_result(
                    PbftLeaderSelectionStatus::InvalidValidationReport,
                    "PBFT_LEADER_SELECTION_INVALID_VALIDATION_REPORT",
                ));
            }
        };

        let mut facts = Vec::with_capacity(snapshot.candidates.len());
        for candidate in &snapshot.candidates {
            let inspection = inspect_canonical_pbft_vote(&candidate.vote_record.vote_rlp)?;
            let validation_status = if candidate.proposed_block_is_valid {
                PbftManagerLeaderBlockValidationStatus::AlreadyValid
            } else {
                match validations.get(&candidate.vote_hash).copied() {
                    Some(PbftLeaderCandidateValidationStatus::Validated) => {
                        PbftManagerLeaderBlockValidationStatus::Validated
                    }
                    Some(PbftLeaderCandidateValidationStatus::Rejected) | None => {
                        PbftManagerLeaderBlockValidationStatus::Rejected
                    }
                    Some(PbftLeaderCandidateValidationStatus::Invalid) => {
                        unreachable!("invalid statuses were rejected")
                    }
                }
            };
            facts.push(PbftManagerLeaderCandidateInputFact {
                vote_hash: candidate.vote_hash,
                block_hash: candidate.block_hash,
                period: request.period,
                credential: vrf::proof_to_hash(&inspection.vrf_proof)?,
                voter_public_key: inspection.recovered_public_key,
                weight_found: inspection.has_embedded_weight,
                weight: inspection.embedded_weight,
                block_in_chain: candidate.block_in_chain,
                proposed_block_found: candidate.proposed_block_found,
                block_validation_status: validation_status,
                pivot_hash: candidate.pivot_hash,
            });
        }

        let plan = plan_pbft_manager_leader_candidates(facts);
        if plan.status == PbftManagerLeaderSelectionStatus::InvalidFact {
            return Ok(empty_result(
                PbftLeaderSelectionStatus::InvalidValidationReport,
                plan.error_code,
            ));
        }

        let selected = if plan.selected {
            snapshot.candidates.iter().find(|candidate| {
                candidate.vote_hash == plan.selected_vote_hash
                    && candidate.block_hash == plan.selected_block_hash
            })
        } else {
            None
        };
        if plan.selected && selected.is_none() {
            return Err(anyhow!(
                "PBFT_LEADER_SELECTION_PLANNER_SELECTED_UNKNOWN_CANDIDATE"
            ));
        }

        // Validate the whole publication set before mutating any entry.
        for command in &plan.valid_blocks {
            let Some(candidate) = snapshot.candidates.iter().find(|candidate| {
                candidate.block_hash == command.block_hash
                    && request.period == command.period
                    && candidate.proposed_block_found
            }) else {
                return Err(anyhow!(
                    "PBFT_LEADER_SELECTION_PLANNER_MARKED_UNKNOWN_CANDIDATE"
                ));
            };
            if proposed.get(command.period, command.block_hash).is_none()
                || candidate.block_in_chain
            {
                return Err(anyhow!(
                    "PBFT_LEADER_SELECTION_PLANNER_MARK_VALID_PRECONDITION_FAILED"
                ));
            }
        }
        if publish_validity {
            for command in &plan.valid_blocks {
                proposed.mark_valid(command.period, command.block_hash)?;
            }
        }

        let Some(selected) = selected else {
            return Ok(empty_result(
                if snapshot.candidates.is_empty() {
                    PbftLeaderSelectionStatus::NoCandidates
                } else {
                    PbftLeaderSelectionStatus::NoEligible
                },
                plan.error_code,
            ));
        };
        Ok(PbftLeaderSelectionResult {
            status: PbftLeaderSelectionStatus::Selected,
            error_code: plan.error_code.to_owned(),
            selected: true,
            selected_vote: selected.vote_record.clone(),
            selected_block_rlp: selected.proposed_block_rlp.clone(),
        })
    }

    /// Selects one leader candidate in a single composed request.
    ///
    /// The method reuses snapshot and finish operations while validating each
    /// externally validated candidate through canonical block decoding and native
    /// composed validation against FinalChain and DAG.
    pub fn select_leader_composed(
        &self,
        final_chain: &FinalChain,
        dag_transaction_service: &DagTransactionService,
        request: PbftComposedLeaderSelectionRequest,
    ) -> Result<PbftLeaderSelectionResult> {
        self.select_leader_with_policy(final_chain, dag_transaction_service, request, true)
    }

    pub(crate) fn select_leader_with_policy(
        &self,
        final_chain: &FinalChain,
        dag_transaction_service: &DagTransactionService,
        request: PbftComposedLeaderSelectionRequest,
        publish_validity: bool,
    ) -> Result<PbftLeaderSelectionResult> {
        let snapshot = self.prepare_leader_selection(request.period, request.round)?;
        let mut validations = Vec::with_capacity(snapshot.candidates.len());

        for candidate in &snapshot.candidates {
            if !candidate.needs_external_validation {
                continue;
            }
            let entry = ProposedBlockEntry {
                period: request.period,
                block_hash: candidate.block_hash,
                block_rlp: candidate.proposed_block_rlp.clone(),
                pivot_hash: candidate.pivot_hash,
                is_valid: candidate.proposed_block_is_valid,
            };
            let composed = pbft_service::proposed_block_validation_candidate(
                &entry,
                PbftProposedBlockAdmissionRequest {
                    period: request.period,
                    block_hash: candidate.block_hash,
                    pbft_gas_limit: request.pbft_gas_limit,
                    extra_data_required: request.extra_data_required,
                    pillar_block_required: request.pillar_block_required,
                },
            )?;
            let validation_plan = self.validate_pbft_block_with_dag_policy(
                final_chain,
                dag_transaction_service,
                composed,
                publish_validity,
            )?;
            let status = match validation_plan.action {
                PbftManagerBlockValidationAction::Accept => {
                    PbftLeaderCandidateValidationStatus::Validated
                }
                PbftManagerBlockValidationAction::Reject
                | PbftManagerBlockValidationAction::WaitForFinalization => {
                    PbftLeaderCandidateValidationStatus::Rejected
                }
                PbftManagerBlockValidationAction::ContractError => {
                    return Err(anyhow!(
                        "PBFT_COMPOSED_LEADER_SELECTION_VALIDATION_CONTRACT_ERROR: {}",
                        validation_plan.error_code
                    ));
                }
                PbftManagerBlockValidationAction::RunCheck => {
                    return Err(anyhow!(
                        "PBFT_COMPOSED_LEADER_SELECTION_VALIDATION_NON_TERMINAL: {}",
                        validation_plan.error_code
                    ));
                }
            };
            validations.push(PbftLeaderCandidateValidation {
                vote_hash: candidate.vote_hash,
                block_hash: candidate.block_hash,
                status,
            });
        }

        self.finish_leader_selection_with_policy(
            PbftLeaderSelectionFinishRequest {
                period: request.period,
                round: request.round,
                snapshot_fingerprint: snapshot.snapshot_fingerprint,
                validations,
            },
            publish_validity,
        )
    }
}

fn empty_result(status: PbftLeaderSelectionStatus, error_code: &str) -> PbftLeaderSelectionResult {
    PbftLeaderSelectionResult {
        status,
        error_code: error_code.to_owned(),
        selected: false,
        selected_vote: PbftVoteStorageRecord {
            hash: H256::zero(),
            vote_rlp: Vec::new(),
        },
        selected_block_rlp: Vec::new(),
    }
}

#[cfg(test)]
mod tests;
