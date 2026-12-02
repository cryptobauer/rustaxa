//! Qualifies retained PBFT certificate evidence and encodes its bound context.

use super::*;

pub(in super::super) fn retained_certificate_context(
    application: &BoundConsensusApplication,
    block: &[u8],
    selection: CertificateInput<'_>,
) -> Result<RetainedCertificateContext> {
    use crate::pbft_vote_validation::{
        PbftCanonicalVoteInspectionStatus, inspect_canonical_pbft_vote,
    };
    use crate::verified_votes::TwoTPlusOneVotedBlockType;
    use rustaxa_pbft_voting::PbftVoteType;
    let round = selection.round();
    let link = rustaxa_types::pbft::PbftBlockLink::try_from(SignedPbftBlockRlp::new(block))?;
    if application.core.pbft.verified_votes_size()? > 65_536 {
        return Err(unavailable(
            "retained certificate source exceeds local capacity",
        ));
    }
    let retained;
    let (step, votes) = if let CertificateInput::Synced(selection) = selection {
        ensure!(
            selection.queue.entry_period == link.period
                && selection.queue.block_hash == link.block_hash,
            "PRODUCTION_SYNC_CERTIFICATE_TARGET_MISMATCH"
        );
        (selection.step, selection.votes.as_slice())
    } else {
        retained = application
            .core
            .pbft
            .verified_votes_get_two_t_plus_one_voted_block_payloads(
                link.period,
                round,
                TwoTPlusOneVotedBlockType::CertVotedBlock,
            )?
            .ok_or_else(|| unavailable("current certificate unavailable"))?;
        if retained.block_hash != link.block_hash || retained.votes.is_empty() {
            return Err(unavailable(
                "current certificate does not match the candidate",
            ));
        }
        if let CertificateInput::Scheduled(selection) = selection {
            ensure!(
                selection.period == link.period && selection.votes == retained.votes.as_slice(),
                "PRODUCTION_SCHEDULED_CERTIFICATE_CHANGED"
            );
        }
        (retained.step, retained.votes.as_slice())
    };
    let mut voters = std::collections::BTreeSet::new();
    let mut size = 0_usize;
    for record in votes {
        size = size
            .checked_add(record.vote_rlp.len())
            .context("PRODUCTION_CERTIFICATE_SIZE_OVERFLOW")?;
        if size > 16 * 1024 * 1024 {
            return Err(unavailable(
                "retained certificate bytes exceed local capacity",
            ));
        }
        let vote = inspect_canonical_pbft_vote(&record.vote_rlp)?;
        ensure!(
            vote.status == PbftCanonicalVoteInspectionStatus::Valid
                && vote.signature_valid
                && vote.vote_hash == record.hash
                && vote.block_hash == link.block_hash
                && vote.period == link.period
                && vote.round == round
                && vote.step == step
                && vote.vote_type == PbftVoteType::Cert
                && vote.has_embedded_weight
                && vote.embedded_weight > 0
                && voters.insert(vote.recovered_voter),
            "PRODUCTION_CERTIFICATE_SOURCE_MISMATCH"
        );
    }
    let qualification = match selection {
        CertificateInput::Admitted(_) => None,
        CertificateInput::Verified(_)
        | CertificateInput::Scheduled(_)
        | CertificateInput::Synced(_) => {
            Some(qualify_certificate(application, link.period, votes)?)
        }
    };
    let dynamic = crate::pbft_application_finalization::prepare_certified_dynamic_lambda(
        &application.core.pbft,
        link.period,
        round,
    )?;
    let plan = &dynamic.plan;
    let verified = qualification.is_some();
    let mut encoded = RlpStream::new_list(if verified { 10 } else { 9 });
    let domain = if verified {
        b"rustaxa-verified-certificate-context".as_slice()
    } else {
        b"rustaxa-retained-certificate-context".as_slice()
    };
    encoded
        .append(&domain)
        .append(&if verified { 2_u8 } else { 1_u8 })
        .append(&link.period)
        .append(&round)
        .append(&link.block_hash)
        .append(&step)
        .begin_list(votes.len());
    for record in votes {
        encoded.append(&record.vote_rlp);
    }
    encoded
        .begin_list(8)
        .append(&plan.apply_dynamic_lambda_update)
        .append(&plan.period_lambda)
        .append(&plan.blocks_per_year)
        .append(&plan.rounds_count_dynamic_lambda)
        .append(&plan.dynamic_lambda)
        .append(&plan.decreased_dynamic_lambda)
        .append(&plan.increased_dynamic_lambda)
        .append(&plan.status.as_u8())
        .begin_list(2)
        .append(&dynamic.last_saved_period_lambda.found)
        .append(&dynamic.last_saved_period_lambda.value);
    if let Some(facts) = &qualification {
        encoded.append(facts);
    }
    Ok(RetainedCertificateContext {
        encoded: encoded.out().to_vec(),
        blocks_per_year: plan.blocks_per_year,
        qualification,
    })
}

fn qualify_certificate(
    application: &BoundConsensusApplication,
    period: u64,
    records: &[crate::pbft_vote_payload::PbftVotePayloadRecord],
) -> Result<Vec<u8>> {
    qualify_certificate_from_chain(
        &application.core.final_chain,
        &application.transition_policy,
        application.core.pbft.pbft_chain_head().size,
        period,
        records,
    )
}

pub(in super::super) fn qualify_certificate_from_chain(
    final_chain: &FinalChain,
    policy: &TransitionPolicy,
    chain_size: u64,
    period: u64,
    records: &[crate::pbft_vote_payload::PbftVotePayloadRecord],
) -> Result<Vec<u8>> {
    use crate::pbft_thresholds::{
        PbftTwoTPlusOneThresholdFact, PbftTwoTPlusOneThresholdRuntime,
        PbftTwoTPlusOneThresholdStatus,
    };
    use crate::pbft_vote_validation::{
        PbftVoteValidationExternalFacts, inspect_canonical_pbft_vote, validate_canonical_pbft_vote,
    };
    use rustaxa_pbft_voting::PbftVoteType;
    let native_period = period
        .checked_sub(1)
        .ok_or_else(|| unavailable("certificate period zero"))?;
    let total = final_chain
        .pbft_dpos_eligible_total_vote_count(native_period)
        .context("PRODUCTION_CERTIFICATE_NATIVE_TOTAL")?
        .ok_or_else(|| unavailable("certificate native total is not ready"))?;
    if total == 0 {
        return Err(unavailable("certificate native total is zero"));
    }
    let threshold =
        PbftTwoTPlusOneThresholdRuntime::new().plan_threshold(PbftTwoTPlusOneThresholdFact {
            pbft_period: native_period,
            vote_type: PbftVoteType::Cert,
            current_pbft_chain_size: chain_size,
            committee_size: policy.committee_size,
            number_of_proposers: policy.number_of_proposers,
            has_total_dpos_votes_count: true,
            total_dpos_votes_count: total,
            future_dpos_state: false,
            unknown_error: false,
        });
    if threshold.status != PbftTwoTPlusOneThresholdStatus::Available
        || !threshold.has_threshold
        || threshold.threshold == 0
    {
        return Err(unavailable(format!(
            "certificate threshold unavailable: {}",
            threshold.error_code
        )));
    }
    let mut voters = RlpStream::new_list(records.len());
    let mut weight = 0_u64;
    for record in records {
        let inspection = inspect_canonical_pbft_vote(&record.vote_rlp)?;
        let voter = inspection.recovered_voter.0;
        let stake = final_chain
            .pbft_dpos_eligible_vote_count(native_period, voter)
            .context("PRODUCTION_CERTIFICATE_NATIVE_VOTER")?
            .ok_or_else(|| unavailable("certificate voter state is not ready"))?;
        if stake == 0 {
            return Err(ProductionCertificateProofError {
                vote_hash: record.hash,
                code: "PBFT_CERTIFICATE_VOTER_INELIGIBLE",
            }
            .into());
        }
        let key = final_chain
            .pbft_vrf_key_with_fallback(native_period, voter)
            .context("PRODUCTION_CERTIFICATE_NATIVE_KEY")?
            .ok_or_else(|| unavailable("eligible certificate voter key is missing"))?;
        let checked = validate_canonical_pbft_vote(
            &record.vote_rlp,
            PbftVoteValidationExternalFacts {
                voter_dpos_ready: true,
                voter_dpos_vote_count: stake,
                total_dpos_ready: true,
                total_dpos_vote_count: total,
                future_dpos_state: false,
                unknown_error: false,
                vrf_key_ready: true,
                has_vrf_key: true,
                vrf_public_key: key,
                strict_vrf: true,
                committee_size: policy.committee_size,
                number_of_proposers: policy.number_of_proposers,
                has_preverified_weight: false,
                preverified_weight: 0,
            },
        )
        .context("PRODUCTION_CERTIFICATE_CRYPTO_CHECK")?;
        if !checked.accepted || !checked.weight_calculated || checked.calculated_weight == 0 {
            return Err(ProductionCertificateProofError {
                vote_hash: record.hash,
                code: checked.error_code,
            }
            .into());
        }
        if checked.calculated_weight != inspection.embedded_weight {
            return Err(unavailable(
                "certificate sidecar differs from native weight",
            ));
        }
        weight = weight
            .checked_add(checked.calculated_weight)
            .ok_or_else(|| unavailable("certificate weight sum overflow"))?;
        voters
            .begin_list(6)
            .append(&inspection.recovered_voter)
            .append(&stake)
            .append(&key.as_slice())
            .append(&checked.calculated_weight)
            .append(&checked.status.as_u8())
            .append(&record.hash);
    }
    if weight < threshold.threshold {
        return Err(unavailable("certificate quorum below native threshold"));
    }
    let mut encoded = RlpStream::new_list(7);
    encoded
        .append(&b"rustaxa-strict-certificate-facts-v1".as_slice())
        .append(&policy.committee_size)
        .append(&policy.number_of_proposers)
        .append(&total)
        .append(&threshold.threshold)
        .append(&weight)
        .append_raw(&voters.out(), 1);
    Ok(encoded.out().to_vec())
}
