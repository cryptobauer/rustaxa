//! Pillar anchor preparation and finalization effect reports.

use super::*;

pub(crate) fn process_pillar_after_finalization(
    ficus_activation: u64,
    pillar_interval: u64,
    finalized_period: u64,
) -> bool {
    if ficus_activation == u64::MAX || pillar_interval == 0 {
        return false;
    }
    let first_pillar_period = if ficus_activation == 0 {
        pillar_interval
    } else {
        ficus_activation
    };
    finalized_period >= first_pillar_period && finalized_period.is_multiple_of(pillar_interval)
}

pub(crate) fn pillar_anchor_state_period(
    finalized_period: u64,
    delegation_delay: u64,
) -> Result<u64> {
    finalized_period
        .checked_sub(delegation_delay)
        .filter(|period| *period > 0)
        .context("PBFT_APPLICATION_FINALIZATION_PILLAR_STATE_PERIOD")
}

pub(crate) struct OwnerPillarAnchor {
    pub data_rlp: Vec<u8>,
    pub generation: u64,
}

pub(crate) fn prepare_owner_pillar_anchor(
    pbft: &PbftService,
    final_chain: &FinalChain,
    period: u64,
    state_root: [u8; 32],
    bridge_root: [u8; 32],
    bridge_epoch: [u8; 32],
) -> Result<OwnerPillarAnchor> {
    let (ficus, interval) = pbft.pillar_schedule();
    let created = pbft.plan_pillar_block_creation_with_final_chain(
        final_chain,
        crate::pillar_chain_service::PillarBlockCreationRequest {
            pillar_block_period: period,
            state_root: state_root.into(),
            bridge_root: bridge_root.into(),
            bridge_epoch: bridge_epoch.into(),
            first_pillar_block_period: if ficus == 0 { interval } else { ficus },
            pillar_blocks_interval: interval,
        },
    )?;
    ensure!(created.creation.valid, "PRODUCTION_PILLAR_ANCHOR_LINKAGE");
    let data = CurrentPillarBlockDataDb {
        pillar_block: PillarBlock {
            period,
            state_root: created.creation.state_root,
            previous_pillar_block_hash: created.creation.previous_pillar_block_hash,
            bridge_root: created.creation.bridge_root,
            epoch: ethereum_types::U256::from_big_endian(&bridge_epoch),
            validator_vote_count_changes: created
                .vote_count_changes
                .into_iter()
                .map(|delta| ValidatorVoteCountChange {
                    address: delta.address,
                    vote_count_change: delta.vote_count_change,
                })
                .collect(),
        },
        vote_counts: created
            .current_vote_counts
            .into_iter()
            .map(|count| ValidatorVoteCount {
                address: count.address,
                vote_count: count.vote_count,
            })
            .collect(),
    };
    Ok(OwnerPillarAnchor {
        data_rlp: data.encode_rlp(),
        generation: created.anchor_generation,
    })
}

/// Applies an exact pillar anchor-state report and returns signing work or the
/// next finalization boundary. The executor cursor is not acknowledged until
/// the pillar block is durably applied and every eligible local vote is signed,
/// admitted, and persisted.
pub fn report_pbft_application_finalization_pillar_anchor(
    pbft: &PbftService,
    dag: &DagTransactionService,
    final_chain: &FinalChain,
    request: &PbftApplicationFinalizationRequest,
    signing_identities: &[(u64, [u8; 20])],
    report: PbftApplicationPillarAnchorReport,
) -> Result<PbftApplicationFinalizationStep> {
    pbft.ensure_finalization_action(
        report.cursor,
        PbftFinalizationRuntimeAction::ProcessPillarBlock,
    )?;
    let decoded = decode_finalization(request)?;
    if !report.succeeded {
        let boundary =
            pbft.fail_finalization_external_effect(report.cursor, 1, report.error_code)?;
        return drive_boundary(
            pbft,
            dag,
            final_chain,
            &decoded,
            request.synchronous,
            None,
            boundary,
        );
    }
    ensure!(
        !report.block_header_rlp.is_empty(),
        "PBFT_APPLICATION_FINALIZATION_PILLAR_HEADER_EMPTY"
    );
    let period = decoded.link.period;
    let (ficus_activation, pillar_interval) = pbft.pillar_schedule();
    let first_pillar_period = if ficus_activation == 0 {
        pillar_interval
    } else {
        ficus_activation
    };
    let creation = pbft.plan_pillar_block_creation_with_vote_counts(
        crate::pillar_chain_service::PillarBlockCreationRequest {
            pillar_block_period: period,
            state_root: report.state_root.into(),
            bridge_root: report.bridge_root.into(),
            bridge_epoch: report.bridge_epoch.into(),
            first_pillar_block_period: first_pillar_period,
            pillar_blocks_interval: pillar_interval,
        },
        report.validator_vote_counts,
    )?;
    ensure!(
        creation.creation.valid,
        "PBFT_APPLICATION_FINALIZATION_PILLAR_LINKAGE_REJECTED"
    );
    let block = PillarBlock {
        period,
        state_root: creation.creation.state_root,
        previous_pillar_block_hash: creation.creation.previous_pillar_block_hash,
        bridge_root: creation.creation.bridge_root,
        epoch: ethereum_types::U256::from_big_endian(&report.bridge_epoch),
        validator_vote_count_changes: creation
            .vote_count_changes
            .into_iter()
            .map(|change| ValidatorVoteCountChange {
                address: change.address,
                vote_count_change: change.vote_count_change,
            })
            .collect(),
    };
    let block_hash = block.hash();
    let data = CurrentPillarBlockDataDb {
        pillar_block: block,
        vote_counts: creation
            .current_vote_counts
            .into_iter()
            .map(|count| ValidatorVoteCount {
                address: count.address,
                vote_count: count.vote_count,
            })
            .collect(),
    };
    pbft.apply_pillar_current_block_data_for_generation(
        data.encode_rlp(),
        creation.anchor_generation,
    )?;

    let vote_period = period
        .checked_add(1)
        .context("PBFT_APPLICATION_FINALIZATION_PILLAR_VOTE_PERIOD_OVERFLOW")?;
    ensure!(
        report.signer_vote_counts.len() == signing_identities.len(),
        "PBFT_APPLICATION_FINALIZATION_PILLAR_SIGNER_FACT_COUNT_MISMATCH"
    );
    let mut drafts = signing_identities
        .iter()
        .zip(report.signer_vote_counts)
        .filter(|(_, vote_count)| *vote_count > 0)
        .map(|((wallet_index, address), validator_vote_count)| {
            let unsigned = PillarVote {
                period: vote_period,
                block_hash,
                signature: [0; 65],
            };
            StartupPillarVoteDraft {
                period: vote_period,
                block_hash,
                digest: unsigned.hash(false),
                wallet_index: *wallet_index,
                expected_voter: *address,
                validator_vote_count,
                total_eligible_vote_count: report.total_eligible_vote_count,
            }
        })
        .collect::<Vec<_>>();
    if !drafts.is_empty() {
        let draft = drafts.remove(0);
        return Ok(PbftApplicationFinalizationStep::PillarSign(
            PbftApplicationPillarSigningRequest {
                cursor: report.cursor,
                draft,
                remaining_drafts: drafts,
            },
        ));
    }
    let boundary = pbft.advance_finalization_pillar_post_processing(
        report.cursor,
        pillar_anchor_state_period(decoded.link.period, final_chain.dpos_delegation_delay())?,
    )?;
    drive_boundary(
        pbft,
        dag,
        final_chain,
        &decoded,
        request.synchronous,
        None,
        boundary,
    )
}

/// Applies one host-signed pillar vote and advances only after all drafts have
/// completed native verification, admission, and persistence.
pub fn report_pbft_application_finalization_pillar_signature(
    pbft: &PbftService,
    _dag: &DagTransactionService,
    _final_chain: &FinalChain,
    _request: &PbftApplicationFinalizationRequest,
    signing: PbftApplicationPillarSigningRequest,
    signature: Vec<u8>,
) -> Result<PbftApplicationFinalizationStep> {
    pbft.ensure_finalization_action(
        signing.cursor,
        PbftFinalizationRuntimeAction::ProcessPillarBlock,
    )?;
    let pillar_vote_rlp = apply_startup_pillar_vote(&signing.draft, &signature, pbft)?;
    Ok(PbftApplicationFinalizationStep::PillarGossip(
        PbftApplicationPillarGossipRequest {
            cursor: signing.cursor,
            pillar_vote_rlp,
            remaining_drafts: signing.remaining_drafts,
        },
    ))
}

/// Result of one exact pillar-vote gossip effect.
/// Values pass unchanged to the existing finalization acknowledgement checks;
/// a failed result preserves its status and diagnostic before the next action.
pub struct PbftApplicationPillarGossipReport {
    /// Whether the requested gossip operation succeeded.
    pub succeeded: bool,
    /// Existing external-effect status, including its failure classification.
    pub status: u8,
    /// Exact external diagnostic; no normalization occurs in this value.
    pub error_code: String,
}

/// Acknowledges exact pillar-vote gossip before requesting the next signature
/// or reporting completed native pillar post-processing.
pub fn report_pbft_application_finalization_pillar_gossip(
    pbft: &PbftService,
    dag: &DagTransactionService,
    final_chain: &FinalChain,
    request: &PbftApplicationFinalizationRequest,
    mut gossip: PbftApplicationPillarGossipRequest,
    report: PbftApplicationPillarGossipReport,
) -> Result<PbftApplicationFinalizationStep> {
    let PbftApplicationPillarGossipReport {
        succeeded,
        status,
        error_code,
    } = report;

    pbft.ensure_finalization_action(
        gossip.cursor,
        PbftFinalizationRuntimeAction::ProcessPillarBlock,
    )?;
    let decoded = decode_finalization(request)?;
    if !succeeded {
        let boundary = pbft.fail_finalization_external_effect(gossip.cursor, status, error_code)?;
        return drive_boundary(
            pbft,
            dag,
            final_chain,
            &decoded,
            request.synchronous,
            None,
            boundary,
        );
    }
    if !gossip.remaining_drafts.is_empty() {
        let draft = gossip.remaining_drafts.remove(0);
        return Ok(PbftApplicationFinalizationStep::PillarSign(
            PbftApplicationPillarSigningRequest {
                cursor: gossip.cursor,
                draft,
                remaining_drafts: gossip.remaining_drafts,
            },
        ));
    }
    let state_period =
        pillar_anchor_state_period(decoded.link.period, final_chain.dpos_delegation_delay())?;
    let boundary = pbft.advance_finalization_pillar_post_processing(gossip.cursor, state_period)?;
    drive_boundary(
        pbft,
        dag,
        final_chain,
        &decoded,
        request.synchronous,
        None,
        boundary,
    )
}
