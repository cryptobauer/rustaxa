//! Builds publication candidates and admits certificates for the test fixture.

use super::*;
use rustaxa_consensus::pbft_vote_generation::{
    PbftVoteGenerationInput, PbftVoteWeightFacts, generate_pbft_vote_with_weight,
};
use rustaxa_consensus::verified_votes::PbftVoteType;
use rustaxa_types::codec::rlp::pbft::SignedPbftBlockRlp;

const SECOND_VRF: [u8; 64] = [
    0x90, 0xf5, 0x9a, 0x7e, 0xe7, 0xa3, 0x92, 0xc8, 0x11, 0xc5, 0xd2, 0x99, 0xb5, 0x57, 0xa4, 0xe0,
    0x9e, 0x61, 0x0d, 0xe7, 0xd1, 0x09, 0xd6, 0xb3, 0xfc, 0xb1, 0x9a, 0xb8, 0xd5, 0x1c, 0x9a, 0x0d,
    0x93, 0x1f, 0x5e, 0x7d, 0xb0, 0x7c, 0x99, 0x69, 0xe4, 0x38, 0xdb, 0x7e, 0x28, 0x7e, 0xab, 0xba,
    0xac, 0xa4, 0x9c, 0xa4, 0x14, 0xf5, 0xf3, 0xa4, 0x02, 0xea, 0x69, 0x97, 0xad, 0xe4, 0x00, 0x81,
];

pub(super) fn admit_certificate(
    application: &ProductionApplication,
    selected: &rustaxa_config::SelectedProductionConfig,
    candidate: &[u8],
    vrf: [u8; 64],
) -> Result<()> {
    let votes = fixture_round_votes(application, selected, candidate, vrf, PbftVoteType::Cert, 3)?;
    application
        .inner
        .application
        .integration_admit_current_certificate(candidate, votes)
}

fn fixture_round_votes(
    application: &ProductionApplication,
    selected: &rustaxa_config::SelectedProductionConfig,
    candidate: &[u8],
    vrf: [u8; 64],
    vote_type: PbftVoteType,
    step: u64,
) -> Result<Vec<Vec<u8>>> {
    let config =
        rustaxa_consensus::production_bootstrap::application_bootstrap_from_selected(selected)?;
    let link = rustaxa_types::pbft::PbftBlockLink::try_from(SignedPbftBlockRlp::new(candidate))?;
    let total = application
        .query_client()
        .final_chain_dpos_eligible_total_vote_count(link.period - 1)?;
    let validators = &selected.bootstrap().final_chain_genesis_validators;
    ensure!(validators.len() == 2, "PUBLICATION_TEST_TWO_VALIDATORS");
    let mut votes = Vec::new();
    for (index, secret) in [[0x66; 32], [0x77; 32]].into_iter().enumerate() {
        let count = application
            .query_client()
            .final_chain_dpos_eligible_vote_count(link.period - 1, validators[index].address)?;
        let vote = generate_pbft_vote_with_weight(
            PbftVoteGenerationInput {
                block_hash: link.block_hash,
                vote_type,
                period: link.period,
                round: 1,
                step,
                node_secret: secret,
                vrf_secret: if index == 0 { vrf } else { SECOND_VRF },
                expected_voter: ethereum_types::H160(validators[index].address),
                expected_vrf_public_key: validators[index].vrf_key,
            },
            PbftVoteWeightFacts {
                voter_dpos_vote_count: count,
                total_dpos_vote_count: total,
                committee_size: config.consensus.pbft.committee_size,
                number_of_proposers: config.consensus.pbft.number_of_proposers,
            },
        )?;
        ensure!(
            vote.accepted && vote.has_weight && vote.weight > 0,
            "PUBLICATION_TEST_CERT_GENERATION:{}",
            vote.error_code
        );
        votes.push(vote.vote_rlp);
    }
    Ok(votes)
}

pub(super) struct PublicationCandidate {
    pub(super) block: Vec<u8>,
    pub(super) transactions: Vec<Vec<u8>>,
    pub(super) bad_order: Vec<u8>,
}

pub(super) fn candidate(
    application: &ProductionApplication,
    selected: &rustaxa_config::SelectedProductionConfig,
    secret: [u8; 32],
    first_nonce: u64,
    vrf: [u8; 64],
    deploy_bridge: bool,
) -> Result<PublicationCandidate> {
    let mut transactions = Vec::new();
    for nonce in first_nonce..first_nonce + 3 {
        let request = if deploy_bridge && nonce == 0 {
            rustaxa_consensus::production_bootstrap::signed_fixture_bridge_creation(
                selected, secret,
            )?
        } else {
            rustaxa_consensus::production_bootstrap::signed_fixture_transaction(
                selected, secret, nonce,
            )?
        };
        transactions.push(request);
    }
    candidate_with_transactions(application, selected, vrf, transactions)
}

pub(super) fn candidate_with_transactions(
    application: &ProductionApplication,
    selected: &rustaxa_config::SelectedProductionConfig,
    vrf: [u8; 64],
    transactions: Vec<Vec<u8>>,
) -> Result<PublicationCandidate> {
    let config =
        rustaxa_consensus::production_bootstrap::application_bootstrap_from_selected(selected)?;
    for request in &transactions {
        let report = application
            .network_client()
            .submit_transaction_from_native_state(request.clone())?;
        ensure!(
            report.accepted && report.transaction_observed,
            "PUBLICATION_TEST_NORMAL_INGRESS:{}",
            report.message
        );
    }
    let period = application
        .query_client()
        .final_chain_last_block_number()?
        .checked_add(1)
        .context("test period")?;
    let (block, _, bad) = application
        .inner
        .application
        .integration_scheduled_transition_candidates(
            &transactions,
            [0x66; 32],
            config
                .final_chain
                .genesis_timestamp
                .checked_add(period)
                .context("test timestamp")?,
        )?;
    admit_certificate(application, selected, &block, vrf)?;
    Ok(PublicationCandidate {
        block,
        transactions,
        bad_order: bad,
    })
}

pub(super) fn prepare_scheduled(
    application: &ProductionApplication,
    block_rlp: &[u8],
) -> Result<crate::PreparedVerifiedProductionTransition> {
    let bound = &application.inner.application;
    let link = rustaxa_types::pbft::PbftBlockLink::try_from(SignedPbftBlockRlp::new(block_rlp))?;
    let votes: Vec<_> = bound
        .integration_certificate_input_snapshot()?
        .votes
        .into_iter()
        .filter(|entry| {
            let vote = &entry.vote;
            vote.period == link.period
                && vote.round == 1
                && vote.vote_type == PbftVoteType::Cert
                && vote.block_hash == link.block_hash
        })
        .map(|entry| entry.weighted_vote)
        .collect();
    let owner_generation = bound.with_transition_preparation(block_rlp, |context, _, _| {
        Ok(context.request().context().facts().owner_generation)
    })?;
    application.with_period_timing(|elapsed| {
        bound
            .with_scheduled_certificate_preparation(
                &ScheduledCertificate {
                    period: link.period,
                    round: 1,
                    block_rlp,
                    votes: &votes,
                    owner_generation,
                },
                |context, concrete, native| {
                    execute_period(context, concrete, native, elapsed)?.into_verified()
                },
            )?
            .context("scheduled certificate stale before test publication")
    })
}

impl ProductionApplication {
    pub(crate) fn check_stored_proposal_for_vote(
        &self,
        current_block: &[u8],
        candidate: &[u8],
    ) -> Result<Option<ProposalExecutionCheck>> {
        let generation = self
            .inner
            .application
            .with_transition_preparation(current_block, |context, _, _| {
                Ok(context.request().context().facts().owner_generation)
            })?;
        ProductionExecutionState::Scheduler(self).check_proposal_transactions(candidate, generation)
    }
}
