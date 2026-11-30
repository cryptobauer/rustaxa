//! Selects among valid local proposal candidates.

use super::*;

/// Canonical bytes for one already-signed local PBFT proposal candidate.
///
/// The native task decodes both payloads, proves their shared identity, and
/// validates the block before ranking the proposal vote. The caller retains
/// its live block/vote pair and uses only the returned input index.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftLocalProposalCandidate {
    /// Canonical signed PBFT block RLP.
    pub block_rlp: Vec<u8>,
    /// Canonical signed proposal-vote RLP including its validated weight.
    pub vote_rlp: Vec<u8>,
}

/// Complete policy and payload input for local proposal leader selection.
///
/// The operation owns decoding, PBFT-chain lookup, composed FinalChain/DAG
/// validation, candidate-status derivation, and deterministic ranking. It does
/// not publish proposals or mutate the proposed-block cache; signing and
/// publication remain retained external boundaries.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftLocalProposalSelectionRequest {
    /// Already-signed candidates in caller order.
    pub candidates: Vec<PbftLocalProposalCandidate>,
    /// Expected PBFT period for every block and vote.
    pub period: u64,
    /// Expected PBFT proposal round for every vote.
    pub round: u64,
    /// Gas limit used by candidate DAG divergency validation.
    pub pbft_gas_limit: u64,
    /// Whether the active hardfork requires decodable block extra data.
    pub extra_data_required: bool,
    /// Whether the active schedule requires a pillar-block anchor.
    pub pillar_block_required: bool,
}

/// Terminal result of native local proposal leader selection.
///
/// `selected_index` is meaningful only when `selected` is true and always
/// refers to the unchanged input ordering. Empty or ineligible input is a
/// successful no-selection result; malformed canonical bytes and dependency
/// failures are returned as operation errors.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftLocalProposalSelectionResult {
    /// Whether one candidate was selected.
    pub selected: bool,
    /// Selected input index, or zero when no candidate was selected.
    pub selected_index: u64,
    /// Stable diagnostic code for logs and bridge consumers.
    pub error_code: &'static str,
}

impl PbftService {
    pub(crate) fn value_proposal_policy(&self, period: u64) -> Result<(u64, u64, Option<Vec<u8>>)> {
        let extra =
            if self.ficus_activation_period != u64::MAX && period >= self.ficus_activation_period {
                let pillar_required = self.pillar_votes_required_for_period(period);
                let pillar = if pillar_required {
                    let decision = self.plan_pillar_current_anchor_decision(
                    crate::pillar_chain::PillarCurrentAnchorDecisionRequest::SelectPreviousPeriod {
                        pbft_period: period,
                    },
                )?;
                    anyhow::ensure!(
                        decision.plan.selected,
                        "CONSENSUS_VALUE_PROPOSAL_PILLAR_MISSING"
                    );
                    decision.current_anchor.map(|anchor| anchor.hash)
                } else {
                    None
                };
                let (major, minor, patch, network) = self.node_version;
                let mut stream = RlpStream::new_list(6);
                stream
                    .append(&major)
                    .append(&minor)
                    .append(&patch)
                    .append(&network);
                stream.append(&self.node_version_suffix);
                if let Some(hash) = pillar {
                    stream.append(&hash);
                } else {
                    stream.append_empty_data();
                }
                Some(stream.out().to_vec())
            } else {
                None
            };
        Ok((self.dag_blocks_size, self.ghost_path_move_back, extra))
    }

    /// Derives the complete native admission policy for a retained proposal.
    ///
    /// The application root uses this when a later PBFT round re-proposes the
    /// previous round's certified next value. The caller supplies only the
    /// canonical proposal identity; hardfork, gas, and pillar policy remain
    /// owned by the native service configuration.
    pub(crate) fn value_proposal_admission_request(
        &self,
        period: u64,
        block_hash: H256,
    ) -> PbftProposedBlockAdmissionRequest {
        PbftProposedBlockAdmissionRequest {
            period,
            block_hash,
            pbft_gas_limit: self.pbft_gas_limit_for_period(period),
            extra_data_required: self.ficus_activation_period != u64::MAX
                && period >= self.ficus_activation_period,
            pillar_block_required: self.pillar_votes_required_for_period(period),
        }
    }

    /// Selects the leader among already-signed local proposal candidates.
    ///
    /// Every candidate is canonically decoded and identity-bound. Proposal
    /// votes are revalidated against native FinalChain/VRF facts, blocks are
    /// checked against the native PBFT chain and composed validation graph,
    /// and the existing native planner owns status derivation and ranking.
    /// The task neither publishes a proposal nor mutates the proposal cache;
    /// it returns only the original input index for the retained C++ signing
    /// and publication boundary.
    pub fn select_local_proposal_candidate(
        &self,
        final_chain: &FinalChain,
        dag_transaction_service: &DagTransactionService,
        request: PbftLocalProposalSelectionRequest,
    ) -> Result<PbftLocalProposalSelectionResult> {
        use crate::pbft::manager::{
            PbftManagerBlockValidationAction, PbftManagerLeaderBlockValidationStatus,
            PbftManagerLeaderCandidateInputFact, plan_pbft_manager_leader_candidates,
        };

        let mut identities = Vec::with_capacity(request.candidates.len());
        let mut facts = Vec::with_capacity(request.candidates.len());
        for candidate in request.candidates {
            let link = PbftBlockLink::try_from(SignedPbftBlockRlp::new(&candidate.block_rlp))?;
            let entry = ProposedBlockEntry {
                period: link.period,
                block_hash: link.block_hash,
                block_rlp: candidate.block_rlp,
                pivot_hash: link.pivot_dag_block_hash,
                is_valid: false,
            };
            let block_candidate = proposed_block_validation_candidate(
                &entry,
                PbftProposedBlockAdmissionRequest {
                    period: request.period,
                    block_hash: link.block_hash,
                    pbft_gas_limit: request.pbft_gas_limit,
                    extra_data_required: request.extra_data_required,
                    pillar_block_required: request.pillar_block_required,
                },
            )?;
            let mut vote = InspectedPbftVote::from_rlp(&candidate.vote_rlp)?;
            let inspection = vote.inspection();
            ensure!(
                inspection.status == PbftCanonicalVoteInspectionStatus::Valid
                    && inspection.signature_valid,
                "PBFT_LOCAL_PROPOSAL_INVALID_VOTE_SIGNATURE"
            );
            ensure!(
                inspection.period == request.period
                    && inspection.round == request.round
                    && inspection.vote_type == PbftVoteType::Propose,
                "PBFT_LOCAL_PROPOSAL_VOTE_CONTEXT_MISMATCH"
            );
            ensure!(
                inspection.block_hash == link.block_hash,
                "PBFT_LOCAL_PROPOSAL_BLOCK_VOTE_MISMATCH"
            );

            let validation = self
                .validate_inspected_vote(
                    final_chain,
                    &mut vote,
                    PbftVoteAdmissionValidationRequest {
                        strict_vrf: true,
                        committee_size: self.committee_size,
                        number_of_proposers: self.number_of_proposers,
                        has_preverified_weight: false,
                        preverified_weight: 0,
                    },
                )
                .context("PBFT_LOCAL_PROPOSAL_VOTE_VALIDATION")?;
            let inspection = vote.inspection();
            let valid_weight = validation.accepted
                && validation.weight_calculated
                && validation.calculated_weight > 0;
            if valid_weight {
                ensure!(
                    inspection.has_embedded_weight
                        && inspection.embedded_weight == validation.calculated_weight,
                    "PBFT_LOCAL_PROPOSAL_EMBEDDED_WEIGHT_MISMATCH"
                );
            }
            let block_in_chain = self
                .pbft_chain_block_exists(link.block_hash)
                .context("PBFT_LOCAL_PROPOSAL_CHAIN_LOOKUP")?;
            let block_validation_status = if !valid_weight || block_in_chain {
                PbftManagerLeaderBlockValidationStatus::Rejected
            } else {
                let validation_plan = self
                    .validate_pbft_block_composed(
                        final_chain,
                        dag_transaction_service,
                        block_candidate,
                    )
                    .context("PBFT_LOCAL_PROPOSAL_BLOCK_VALIDATION")?;
                match validation_plan.action {
                    PbftManagerBlockValidationAction::Accept => {
                        PbftManagerLeaderBlockValidationStatus::Validated
                    }
                    PbftManagerBlockValidationAction::Reject
                    | PbftManagerBlockValidationAction::WaitForFinalization => {
                        PbftManagerLeaderBlockValidationStatus::Rejected
                    }
                    PbftManagerBlockValidationAction::ContractError
                    | PbftManagerBlockValidationAction::RunCheck => {
                        return Err(anyhow!(
                            "native local proposal block validation returned non-terminal action: {}",
                            validation_plan.error_code
                        ));
                    }
                }
            };

            identities.push((inspection.vote_hash, link.block_hash));
            facts.push(PbftManagerLeaderCandidateInputFact {
                vote_hash: inspection.vote_hash,
                block_hash: link.block_hash,
                period: request.period,
                credential: validation.vrf_output,
                voter_public_key: inspection.recovered_public_key,
                weight_found: valid_weight,
                weight: validation.calculated_weight,
                block_in_chain,
                proposed_block_found: true,
                block_validation_status,
                pivot_hash: link.pivot_dag_block_hash,
            });
        }

        let plan = plan_pbft_manager_leader_candidates(facts);
        if !plan.selected {
            return Ok(PbftLocalProposalSelectionResult {
                selected: false,
                selected_index: 0,
                error_code: plan.error_code,
            });
        }
        let selected_index = identities
            .iter()
            .rposition(|(vote_hash, block_hash)| {
                *vote_hash == plan.selected_vote_hash && *block_hash == plan.selected_block_hash
            })
            .ok_or_else(|| anyhow!("PBFT_LOCAL_PROPOSAL_SELECTED_UNKNOWN_CANDIDATE"))?;
        Ok(PbftLocalProposalSelectionResult {
            selected: true,
            selected_index: u64::try_from(selected_index)
                .context("PBFT_LOCAL_PROPOSAL_SELECTED_INDEX_OVERFLOW")?,
            error_code: plan.error_code,
        })
    }
}
