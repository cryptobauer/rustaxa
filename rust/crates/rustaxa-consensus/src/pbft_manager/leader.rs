//! Selects and ranks PBFT leader candidates.

use super::*;

/// Computes the legacy PBFT proposer ranking hash for one vote index.
///
/// Inputs are the proposal vote VRF output, recovered voter public key, and
/// one-based vote-weight index. The output matches C++ `getVoterIndexHash`:
/// Keccak256 over RLP list `[credential, voter_public_key, index]`.
#[must_use]
pub fn pbft_manager_voter_index_hash(
    credential: [u8; 64],
    voter_public_key: [u8; 64],
    index: u64,
) -> H256 {
    let mut stream = RlpStream::new_list(3);
    stream.append(&credential.as_slice());
    stream.append(&voter_public_key.as_slice());
    stream.append(&index);
    keccak256(&stream.out())
}

/// Computes the legacy proposal rank for a weighted PBFT proposal vote.
///
/// The rank is the lowest voter-index hash across the vote's positive weight.
/// A zero weight has no valid rank and returns `None` so callers can surface an
/// explicit invalid fact instead of silently selecting the vote.
#[must_use]
pub fn pbft_manager_proposal_rank_hash(
    credential: [u8; 64],
    voter_public_key: [u8; 64],
    weight: u64,
) -> Option<H256> {
    if weight == 0 {
        return None;
    }

    let mut lowest_hash = pbft_manager_voter_index_hash(credential, voter_public_key, 1);
    for index in 2..=weight {
        let candidate = pbft_manager_voter_index_hash(credential, voter_public_key, index);
        if lowest_hash > candidate {
            lowest_hash = candidate;
        }
    }
    Some(lowest_hash)
}

/// Selects the PBFT leader candidate from C++-collected proposal facts.
///
/// C++ supplies live-object and validation status facts; Rust owns the
/// deterministic rank ordering, duplicate-rank overwrite rule, in-chain/invalid
/// skipping, and null-anchor fallback. The function does not materialize or
/// mutate blocks or votes.
#[must_use]
pub fn plan_pbft_manager_leader_selection(
    candidates: Vec<PbftManagerLeaderCandidateFact>,
) -> PbftManagerLeaderSelectionPlan {
    if candidates.is_empty() {
        return pbft_manager_leader_no_selection(
            PbftManagerLeaderSelectionStatus::Empty,
            "PBFT_MANAGER_LEADER_EMPTY",
        );
    }

    let mut ranked_candidates = BTreeMap::<H256, PbftManagerLeaderCandidateFact>::new();
    for candidate in candidates {
        if candidate.status == PbftManagerLeaderCandidateStatus::Unknown {
            return pbft_manager_leader_no_selection(
                PbftManagerLeaderSelectionStatus::InvalidFact,
                "PBFT_MANAGER_LEADER_UNKNOWN_CANDIDATE_STATUS",
            );
        }
        if candidate.weight == 0 {
            ranked_candidates.insert(
                candidate.vote_hash,
                PbftManagerLeaderCandidateFact {
                    status: PbftManagerLeaderCandidateStatus::InvalidVoteWeight,
                    ..candidate
                },
            );
            continue;
        }
        let Some(rank) = pbft_manager_proposal_rank_hash(
            candidate.credential,
            candidate.voter_public_key,
            candidate.weight,
        ) else {
            return pbft_manager_leader_no_selection(
                PbftManagerLeaderSelectionStatus::InvalidFact,
                "PBFT_MANAGER_LEADER_INVALID_WEIGHT",
            );
        };
        ranked_candidates.insert(rank, candidate);
    }

    let mut null_anchor_fallback = None;
    for candidate in ranked_candidates.into_values() {
        if candidate.status != PbftManagerLeaderCandidateStatus::Ready {
            continue;
        }
        let from_null_anchor = candidate.pivot_hash == H256::zero();
        if from_null_anchor {
            if null_anchor_fallback.is_none() {
                null_anchor_fallback = Some(candidate);
            }
            continue;
        }
        return pbft_manager_leader_selected(candidate, false);
    }

    if let Some(candidate) = null_anchor_fallback {
        return pbft_manager_leader_selected(candidate, true);
    }

    pbft_manager_leader_no_selection(
        PbftManagerLeaderSelectionStatus::NoEligibleCandidate,
        "PBFT_MANAGER_LEADER_NO_ELIGIBLE_CANDIDATE",
    )
}

/// Derives PBFT proposal candidate statuses and selects the leader.
///
/// C++ supplies compact live lookup and validation facts for every proposal
/// vote. Rust derives candidate status in the legacy order, emits mark-valid
/// commands for accepted but previously unmarked blocks, and then applies the
/// Rust-owned leader ranking/null-anchor fallback rules.
#[must_use]
pub fn plan_pbft_manager_leader_candidates(
    candidates: Vec<PbftManagerLeaderCandidateInputFact>,
) -> PbftManagerLeaderCandidatePlan {
    let mut valid_blocks = Vec::new();
    let mut selection_candidates = Vec::with_capacity(candidates.len());

    for candidate in candidates {
        let mut status = PbftManagerLeaderCandidateStatus::Ready;
        let weight = if !candidate.weight_found || candidate.weight == 0 {
            status = PbftManagerLeaderCandidateStatus::InvalidVoteWeight;
            0
        } else {
            candidate.weight
        };

        if status == PbftManagerLeaderCandidateStatus::Ready {
            if candidate.block_hash == H256::zero() {
                status = PbftManagerLeaderCandidateStatus::NullVoteBlockHash;
            } else if candidate.block_in_chain {
                status = PbftManagerLeaderCandidateStatus::BlockInChain;
            } else if !candidate.proposed_block_found {
                status = PbftManagerLeaderCandidateStatus::BlockMissingOrInvalid;
            } else {
                match candidate.block_validation_status {
                    PbftManagerLeaderBlockValidationStatus::AlreadyValid => {}
                    PbftManagerLeaderBlockValidationStatus::Validated => {
                        valid_blocks.push(PbftManagerLeaderValidBlockCommand {
                            period: candidate.period,
                            block_hash: candidate.block_hash,
                        });
                    }
                    PbftManagerLeaderBlockValidationStatus::Rejected => {
                        status = PbftManagerLeaderCandidateStatus::BlockMissingOrInvalid;
                    }
                    PbftManagerLeaderBlockValidationStatus::Unknown => {
                        return pbft_manager_candidate_plan_from_selection(
                            pbft_manager_leader_no_selection(
                                PbftManagerLeaderSelectionStatus::InvalidFact,
                                "PBFT_MANAGER_LEADER_UNKNOWN_BLOCK_VALIDATION_STATUS",
                            ),
                            valid_blocks,
                        );
                    }
                }
            }
        }

        selection_candidates.push(PbftManagerLeaderCandidateFact {
            vote_hash: candidate.vote_hash,
            block_hash: candidate.block_hash,
            period: candidate.period,
            credential: candidate.credential,
            voter_public_key: candidate.voter_public_key,
            weight,
            status,
            pivot_hash: candidate.pivot_hash,
        });
    }

    let selection = plan_pbft_manager_leader_selection(selection_candidates);
    pbft_manager_candidate_plan_from_selection(selection, valid_blocks)
}

fn pbft_manager_candidate_plan_from_selection(
    selection: PbftManagerLeaderSelectionPlan,
    valid_blocks: Vec<PbftManagerLeaderValidBlockCommand>,
) -> PbftManagerLeaderCandidatePlan {
    PbftManagerLeaderCandidatePlan {
        status: selection.status,
        selected: selection.selected,
        selected_vote_hash: selection.selected_vote_hash,
        selected_block_hash: selection.selected_block_hash,
        selected_period: selection.selected_period,
        selected_from_null_anchor: selection.selected_from_null_anchor,
        valid_blocks,
        error_code: selection.error_code,
    }
}

fn pbft_manager_leader_selected(
    candidate: PbftManagerLeaderCandidateFact,
    selected_from_null_anchor: bool,
) -> PbftManagerLeaderSelectionPlan {
    PbftManagerLeaderSelectionPlan {
        status: PbftManagerLeaderSelectionStatus::Selected,
        selected: true,
        selected_vote_hash: candidate.vote_hash,
        selected_block_hash: candidate.block_hash,
        selected_period: candidate.period,
        selected_from_null_anchor,
        error_code: "",
    }
}

fn pbft_manager_leader_no_selection(
    status: PbftManagerLeaderSelectionStatus,
    error_code: &'static str,
) -> PbftManagerLeaderSelectionPlan {
    PbftManagerLeaderSelectionPlan {
        status,
        selected: false,
        selected_vote_hash: H256::zero(),
        selected_block_hash: H256::zero(),
        selected_period: 0,
        selected_from_null_anchor: false,
        error_code,
    }
}

pub(super) fn keccak256(data: &[u8]) -> H256 {
    let mut output = [0_u8; 32];
    let mut hasher = Keccak::v256();
    hasher.update(data);
    hasher.finalize(&mut output);
    H256::from(output)
}
