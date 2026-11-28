//! Candidate snapshots, stale-state fingerprints, and validation report matching.

use super::*;

pub(super) fn build_leader_selection_snapshot(
    service: &PbftService,
    runtime: &crate::pbft_vote_runtime::PbftVoteAdmissionRuntime,
    proposed: &ProposedBlocks,
    period: u64,
    round: u64,
) -> Result<PbftLeaderSelectionSnapshot> {
    let mut candidates = Vec::new();
    for vote in runtime
        .verified_votes()
        .snapshot_votes()
        .into_iter()
        .filter(|vote| {
            vote.period == period
                && vote.round == round
                && vote.step == 1
                && vote.vote_type == PbftVoteType::Propose
        })
    {
        let weighted_payload = runtime
            .weighted_payload(vote.vote_hash)
            .cloned()
            .ok_or_else(|| anyhow!("PBFT_LEADER_SELECTION_MISSING_VOTE_PAYLOAD"))?;
        let vote_record = PbftVoteStorageRecord {
            hash: weighted_payload.hash,
            vote_rlp: weighted_payload.vote_rlp,
        };
        let proposed_block = proposed.get(period, vote.block_hash);
        let block_in_chain = if vote.block_hash.is_zero() {
            false
        } else {
            service.chain().block_exists(vote.block_hash)?
        };
        let proposed_block_found = proposed_block.is_some();
        let proposed_block_is_valid = proposed_block
            .as_ref()
            .map(|block| block.is_valid)
            .unwrap_or(false);
        candidates.push(PbftLeaderCandidateSnapshot {
            vote_hash: vote.vote_hash,
            block_hash: vote.block_hash,
            vote_record,
            proposed_block_found,
            proposed_block_is_valid,
            proposed_block_rlp: proposed_block
                .as_ref()
                .map(|block| block.block_rlp.clone())
                .unwrap_or_default(),
            pivot_hash: proposed_block
                .as_ref()
                .map(|block| block.pivot_hash)
                .unwrap_or_default(),
            block_in_chain,
            needs_external_validation: !vote.block_hash.is_zero()
                && !block_in_chain
                && proposed_block_found
                && !proposed_block_is_valid,
        });
    }
    candidates.sort_by_key(|candidate| candidate.vote_hash);
    let snapshot_fingerprint = fingerprint(period, round, &candidates);
    Ok(PbftLeaderSelectionSnapshot {
        status: if candidates.is_empty() {
            PbftLeaderSelectionStatus::NoCandidates
        } else {
            PbftLeaderSelectionStatus::Selected
        },
        error_code: if candidates.is_empty() {
            "PBFT_LEADER_SELECTION_NO_CANDIDATES"
        } else {
            "PBFT_LEADER_SELECTION_READY"
        }
        .to_owned(),
        period,
        round,
        snapshot_fingerprint,
        candidates,
    })
}

pub(super) fn validate_reports(
    candidates: &[PbftLeaderCandidateSnapshot],
    reports: Vec<PbftLeaderCandidateValidation>,
) -> std::result::Result<BTreeMap<H256, PbftLeaderCandidateValidationStatus>, ()> {
    let expected = candidates
        .iter()
        .filter(|candidate| candidate.needs_external_validation)
        .map(|candidate| (candidate.vote_hash, candidate.block_hash))
        .collect::<BTreeMap<_, _>>();
    if reports.len() != expected.len() {
        return Err(());
    }
    let mut seen = BTreeSet::new();
    let mut validated = BTreeMap::new();
    for report in reports {
        if !seen.insert(report.vote_hash)
            || expected.get(&report.vote_hash).copied() != Some(report.block_hash)
            || report.status == PbftLeaderCandidateValidationStatus::Invalid
        {
            return Err(());
        }
        validated.insert(report.vote_hash, report.status);
    }
    Ok(validated)
}

fn fingerprint(period: u64, round: u64, candidates: &[PbftLeaderCandidateSnapshot]) -> [u8; 32] {
    let mut hasher = Keccak::v256();
    hasher.update(b"RUSTAXA_PBFT_LEADER_SELECTION_V1");
    hasher.update(&period.to_be_bytes());
    hasher.update(&round.to_be_bytes());
    hasher.update(&(candidates.len() as u64).to_be_bytes());
    for candidate in candidates {
        hasher.update(candidate.vote_hash.as_bytes());
        hasher.update(candidate.block_hash.as_bytes());
        hasher.update(candidate.vote_record.hash.as_bytes());
        hasher.update(&keccak256(&candidate.vote_record.vote_rlp));
        hasher.update(&[u8::from(candidate.proposed_block_found)]);
        hasher.update(&[u8::from(candidate.proposed_block_is_valid)]);
        hasher.update(candidate.pivot_hash.as_bytes());
        hasher.update(&keccak256(&candidate.proposed_block_rlp));
        hasher.update(&[u8::from(candidate.block_in_chain)]);
    }
    let mut output = [0; 32];
    hasher.finalize(&mut output);
    output
}

pub(super) fn keccak256(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Keccak::v256();
    hasher.update(bytes);
    let mut output = [0; 32];
    hasher.finalize(&mut output);
    output
}
