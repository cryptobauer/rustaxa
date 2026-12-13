//! Plans and starts owner and application finalization for certified blocks.

use super::*;

/// Reads the existing reward timing plan for one exact certified period and round.
pub(crate) fn prepare_certified_dynamic_lambda(
    pbft: &PbftService,
    period: u64,
    round: u64,
) -> Result<crate::pbft::service::PbftFinalizationDynamicLambdaDecision> {
    let snapshot = pbft.manager_snapshot();
    let policy = pbft.process_synced_policy();
    let (lambda_max, lambda_default) = pbft.cacti_lambda_policy();
    let dynamic = pbft.plan_finalization_dynamic_lambda(PbftDynamicLambdaFact {
        dynamic_lambda_active: period >= pbft.cacti_block(),
        finalized_period: period,
        finalized_round: round,
        pre_adjust_rounds_count_dynamic_lambda: snapshot.rounds_count_dynamic_lambda,
        pre_adjust_dynamic_lambda: snapshot.dynamic_lambda_ms,
        config: PbftDynamicLambdaConfig {
            cacti_block_num: pbft.cacti_block(),
            lambda_min: policy.lambda_min_ms,
            lambda_max,
            lambda_default,
            lambda_change_interval: policy.lambda_change_interval,
            lambda_change: policy.lambda_change_ms,
            consensus_delay: policy.consensus_delay_ms,
            dpos_blocks_per_year: policy.dpos_blocks_per_year,
        },
    })?;
    ensure!(
        dynamic.plan.status == crate::pbft::finalization::PbftFinalizationStatus::Accepted,
        "PBFT_APPLICATION_FINALIZATION_DYNAMIC_LAMBDA_REJECTED"
    );
    Ok(dynamic)
}

/// Plans the writes and can reserve a pillar preparation token before the batch commits.
pub(crate) fn plan_owner_finalization(
    pbft: &PbftService,
    request: PbftApplicationFinalizationRequest,
    checked: &crate::pbft_execution_validation::PbftExecutionRequest,
) -> Result<(
    crate::pbft::finalization::PbftFinalizationPlan,
    Option<crate::pillar_vote_service::PillarBlockFinalizationPrepareResult>,
)> {
    let decoded = period_data::decode_finalization_with_request(&request, Some(checked))?;
    let policy = pbft.process_synced_policy();
    let dynamic = prepare_certified_dynamic_lambda(pbft, decoded.link.period, decoded.cert.round)?;
    let (ficus, interval) = pbft.pillar_schedule();
    let process_pillar = process_pillar_after_finalization(ficus, interval, decoded.link.period);
    let pillar = decoded
        .pillar_hash
        .map(|hash| {
            pbft.prepare_pillar_block_finalization(PillarBlockFinalizationRequest {
                requested_pillar_block_hash: hash.into(),
            })
        })
        .transpose()?;
    if let Some(prepared) = &pillar {
        ensure!(
            prepared.success
                && prepared.has_prepared_pillar_block
                && prepared.selected_vote_count > 0,
            "PRODUCTION_PILLAR_CERTIFICATE_UNAVAILABLE"
        );
    }
    let intent = PbftFinalizationIntent {
        block_hash: decoded.link.block_hash,
        block_period: decoded.link.period,
        block_prev_hash: decoded.link.prev_block_hash,
        pivot_dag_anchor_hash: decoded.link.pivot_dag_block_hash,
        has_pillar_block: decoded.has_pillar_block,
        pillar_block_finalized: true,
        request_dynamic_lambda_update: dynamic.plan.apply_dynamic_lambda_update,
        cert_vote_count: request.current_cert_vote_rlps.len() as u64,
        sample_cert_vote_block_hash: decoded.cert.block_hash,
        sample_cert_vote_period: decoded.cert.period,
        sample_cert_vote_round: decoded.cert.round,
        sample_cert_vote_step: decoded.cert.step,
        block_lambda: dynamic.plan.period_lambda,
        last_saved_period_lambda_found: dynamic.last_saved_period_lambda.found,
        last_saved_period_lambda: dynamic.last_saved_period_lambda.value,
        dynamic_blocks_per_year: dynamic.plan.blocks_per_year,
        rounds_count_dynamic_lambda: dynamic.plan.rounds_count_dynamic_lambda,
        dynamic_lambda: dynamic.plan.dynamic_lambda,
        dpos_blocks_per_year: policy.dpos_blocks_per_year,
        period_data_rlp: request.period_data_rlp,
        ordered_dag_block_hashes: decoded.ordered_dag_hashes.clone(),
        ordered_transaction_hashes: decoded.ordered_transaction_hashes.clone(),
        process_pillar_block_after_advance: process_pillar,
    };
    let plan = pbft.plan_finalization_intent(intent)?;
    ensure!(
        plan.finalize_block,
        "PRODUCTION_PBFT_PUBLICATION_PLAN_REJECTED:{:?}",
        plan.status
    );
    Ok((plan, pillar))
}

/// Starts or resumes finalization and returns the next required action or terminal result.
pub fn prepare_pbft_application_finalization(
    pbft: &PbftService,
    dag: &DagTransactionService,
    final_chain: &FinalChain,
    request: PbftApplicationFinalizationRequest,
) -> Result<PreparedPbftApplicationFinalization> {
    let mut decoded = decode_finalization(&request)?;
    decoded.previous_cert_vote_rlps = previous_cert_vote_rlps(pbft, &decoded)?;
    let policy = pbft.process_synced_policy();
    let dynamic = prepare_certified_dynamic_lambda(pbft, decoded.link.period, decoded.cert.round)?;
    let (ficus_activation, pillar_interval) = pbft.pillar_schedule();
    let process_pillar =
        process_pillar_after_finalization(ficus_activation, pillar_interval, decoded.link.period);
    let resume = pbft.pbft_chain_block_exists(decoded.link.block_hash)?;
    let pillar_preparation = (!resume)
        .then_some(
            decoded
                .pillar_hash
                .map(|hash| {
                    pbft.prepare_pillar_block_finalization(PillarBlockFinalizationRequest {
                        requested_pillar_block_hash: hash.0,
                    })
                })
                .transpose()?,
        )
        .flatten();
    if let Some(prepared) = &pillar_preparation {
        ensure!(
            prepared.success
                && prepared.has_prepared_pillar_block
                && prepared.selected_vote_count > 0,
            "PBFT_APPLICATION_FINALIZATION_PILLAR_PREFLIGHT_REJECTED"
        );
    }
    let intent = PbftFinalizationIntent {
        block_hash: decoded.link.block_hash,
        block_period: decoded.link.period,
        block_prev_hash: decoded.link.prev_block_hash,
        pivot_dag_anchor_hash: decoded.link.pivot_dag_block_hash,
        has_pillar_block: decoded.has_pillar_block,
        pillar_block_finalized: pillar_preparation.is_some() || !decoded.has_pillar_block,
        request_dynamic_lambda_update: dynamic.plan.apply_dynamic_lambda_update,
        cert_vote_count: request.current_cert_vote_rlps.len() as u64,
        sample_cert_vote_block_hash: decoded.cert.block_hash,
        sample_cert_vote_period: decoded.cert.period,
        sample_cert_vote_round: decoded.cert.round,
        sample_cert_vote_step: decoded.cert.step,
        block_lambda: dynamic.plan.period_lambda,
        last_saved_period_lambda_found: dynamic.last_saved_period_lambda.found,
        last_saved_period_lambda: dynamic.last_saved_period_lambda.value,
        dynamic_blocks_per_year: dynamic.plan.blocks_per_year,
        rounds_count_dynamic_lambda: dynamic.plan.rounds_count_dynamic_lambda,
        dynamic_lambda: dynamic.plan.dynamic_lambda,
        dpos_blocks_per_year: policy.dpos_blocks_per_year,
        period_data_rlp: request.period_data_rlp,
        ordered_dag_block_hashes: decoded.ordered_dag_hashes.clone(),
        ordered_transaction_hashes: decoded.ordered_transaction_hashes.clone(),
        process_pillar_block_after_advance: process_pillar,
    };
    let plan = if resume {
        pbft.plan_finalization_resume_intent(intent)?
    } else {
        pbft.plan_finalization_intent(intent)?
    };
    if !plan.finalize_block {
        return Ok(PreparedPbftApplicationFinalization {
            step: PbftApplicationFinalizationStep::Rejected {
                error_code: format!(
                    "PBFT_APPLICATION_FINALIZATION_PLAN_REJECTED:{:?}",
                    plan.status
                ),
            },
            pillar_observation: None,
        });
    }
    let mut primary_stage = PbftFinalizationStorageWriteStage::default();
    if let Some(prepared) = &pillar_preparation {
        primary_stage.has_prepared_pillar_block = true;
        primary_stage.prepared_pillar_block_period = prepared.prepared_pillar_block_period;
        primary_stage.prepared_pillar_block_rlp = prepared.prepared_pillar_block_rlp.clone();
    }
    let boundary = pbft.start_finalization_executor(
        dag,
        crate::pbft::manager::PbftFinalizationExecutorStartRequest {
            plan,
            mode: if resume {
                PbftFinalizationExecutorStartMode::Resume {
                    final_chain_last_block: final_chain.last_block_number()?,
                }
            } else {
                PbftFinalizationExecutorStartMode::Fresh {
                    primary_stages: vec![primary_stage],
                    sync: request.synchronous,
                }
            },
        },
    )?;
    let pillar_observation = if let Some(prepared) = pillar_preparation {
        let block_data_rlp = if prepared.should_emit {
            Some(
                PillarBlockData {
                    pillar_block: PillarBlock::decode_rlp(&prepared.prepared_pillar_block_rlp)?,
                    pillar_votes: prepared
                        .votes
                        .iter()
                        .map(|vote| PillarVote::decode_rlp(&vote.vote_rlp))
                        .collect::<Result<Vec<_>>>()?,
                }
                .encode_rlp()?,
            )
        } else {
            None
        };
        let acknowledged = pbft.acknowledge_pillar_block_finalization(
            PillarBlockFinalizationAcknowledgeRequest {
                anchor_generation: prepared.preparation_anchor_generation,
                preparation_token: prepared.preparation_token,
            },
        )?;
        ensure!(
            acknowledged.should_emit == block_data_rlp.is_some(),
            "PBFT_APPLICATION_FINALIZATION_PILLAR_OBSERVER_FLAG_MISMATCH"
        );
        block_data_rlp.map(|block_data_rlp| PbftApplicationPillarObservation {
            block_hash: acknowledged.latest_finalized_hash,
            block_data_rlp,
        })
    } else {
        None
    };
    Ok(PreparedPbftApplicationFinalization {
        step: drive_boundary(
            pbft,
            dag,
            final_chain,
            &decoded,
            request.synchronous,
            Some(dynamic.plan.blocks_per_year),
            boundary,
        )?,
        pillar_observation,
    })
}

/// Builds period data from the proposal and starts finalization. Keep the returned request
/// for subsequent reports about this certificate.
pub fn prepare_certified_pbft_application_finalization(
    pbft: &PbftService,
    dag: &DagTransactionService,
    final_chain: &FinalChain,
    proposed_block_rlp: Vec<u8>,
    current_cert_vote_rlps: Vec<Vec<u8>>,
    synchronous: bool,
) -> Result<(
    PbftApplicationFinalizationRequest,
    PreparedPbftApplicationFinalization,
)> {
    let request = build_certified_application_finalization_request(
        pbft,
        dag,
        proposed_block_rlp,
        current_cert_vote_rlps,
        synchronous,
        None,
    )?;
    let prepared = prepare_pbft_application_finalization(pbft, dag, final_chain, request.clone())?;
    Ok((request, prepared))
}
