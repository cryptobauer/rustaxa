//! Classifies a persisted finalization and determines whether it can resume.

use super::*;

/// Durable resume classification for an already-persisted PBFT block.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftFinalizationResumeStatus {
    /// The candidate is not known to finalized-period storage.
    NotPersisted,
    /// Durable finalization state is complete for this block.
    Complete,
    /// Primary finalized-period storage is present, but FinalChain still needs replay.
    NeedsFinalChainReplay,
    /// FinalChain is caught up, but executed-status persistence is still missing.
    NeedsExecutedStatusPersistence,
    /// Required primary finalized-period facts are missing.
    MissingPrimaryFacts,
    /// Primary finalized-period facts conflict with the expected block payload.
    ConflictingPrimaryFacts,
    /// Dynamic-lambda persistence is required before final-chain replay is safe.
    NeedsDynamicLambdaPersistence,
    /// Pillar post-processing may be missing, but no durable proof exists for replay.
    NeedsPillarPostProcessingReplay,
    /// Internal contract error or impossible status in transport facts.
    ContractError,
    /// Unknown status code produced from bridge inputs.
    Unknown,
}

impl PbftFinalizationResumeStatus {
    /// Stable bridge code for C++.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::NotPersisted => 0,
            Self::Complete => 1,
            Self::NeedsFinalChainReplay => 2,
            Self::NeedsExecutedStatusPersistence => 3,
            Self::MissingPrimaryFacts => 4,
            Self::ConflictingPrimaryFacts => 5,
            Self::NeedsDynamicLambdaPersistence => 6,
            Self::NeedsPillarPostProcessingReplay => 7,
            Self::ContractError => 255,
            Self::Unknown => 254,
        }
    }
}

/// Storage-derived facts used to classify a duplicate PBFT finalization.
///
/// The facts intentionally describe durable storage only. They do not claim
/// whether C++ live side effects such as DAG manager mutation, transaction
/// sidecars, timers, or period advancement completed, because those do not yet
/// have a durable Rust-owned cursor.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftFinalizationResumeFact {
    /// Whether PBFT block-to-period storage says this block was already persisted.
    pub block_in_chain: bool,
    /// Finalized PBFT block period.
    pub block_period: u64,
    /// Highest FinalChain block durably finalized.
    pub final_chain_last_block: u64,
    /// Whether the PBFT block hash maps to the expected period.
    pub pbft_period_mapping_matches: bool,
    /// Whether the period-data row exists and matches the expected canonical RLP.
    pub period_data_matches: bool,
    /// Whether all planned DAG finalized-position indexes exist with expected values.
    pub dag_positions_match: bool,
    /// Whether all planned transaction finalized-location indexes exist with expected values.
    pub transaction_positions_match: bool,
    /// Whether any required primary finalized-period fact is missing.
    pub missing_primary_facts: bool,
    /// Whether any immutable finalized-period fact conflicts with expected values.
    pub conflicting_primary_facts: bool,
    /// Whether dynamic-lambda persistence is required for this block.
    pub dynamic_lambda_required: bool,
    /// Whether required dynamic-lambda period state already matches storage.
    pub dynamic_lambda_persisted: bool,
    /// Whether executed PBFT status already matches the expected value.
    pub executed_status_persisted: bool,
    /// Whether pillar post-processing is required after period advance.
    pub pillar_post_processing_required: bool,
}

/// Rust classification for an already-persisted PBFT finalization candidate.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftFinalizationResumePlan {
    /// Stable resume status.
    pub status: PbftFinalizationResumeStatus,
    /// True when the duplicate path should not be treated as a blind duplicate.
    pub duplicate_classified: bool,
    /// True when durable state is complete and no replay is needed.
    pub complete: bool,
    /// Ordered durable replay actions that are safe to reason about from storage facts.
    pub replay_actions: Vec<PbftFinalizationRuntimeAction>,
    /// Stable bridge-visible error code for non-complete classifications.
    pub error_code: String,
}

/// Classifies durable PBFT finalization state for an already-persisted block.
///
/// This planner is deliberately separate from normal finalization admission:
/// `plan_pbft_finalization_intent` still rejects `block_in_chain=true`, while
/// this function inspects storage-derived facts for duplicate/restart paths.
/// It only returns actions whose need can be inferred from durable state. The
/// application runtime coordinates live DAG, transaction, vote, timer, and
/// period-reset continuation outside this pure classifier.
pub fn plan_pbft_finalization_resume(
    fact: PbftFinalizationResumeFact,
) -> PbftFinalizationResumePlan {
    if !fact.block_in_chain {
        return PbftFinalizationResumePlan {
            status: PbftFinalizationResumeStatus::NotPersisted,
            duplicate_classified: false,
            complete: false,
            replay_actions: Vec::new(),
            error_code: "PBFT_FINALIZE_RESUME_NOT_PERSISTED".to_string(),
        };
    }

    if fact.conflicting_primary_facts {
        return PbftFinalizationResumePlan {
            status: PbftFinalizationResumeStatus::ConflictingPrimaryFacts,
            duplicate_classified: true,
            complete: false,
            replay_actions: Vec::new(),
            error_code: "PBFT_FINALIZE_RESUME_CONFLICTING_PRIMARY_FACTS".to_string(),
        };
    }

    let primary_complete = fact.pbft_period_mapping_matches
        && fact.period_data_matches
        && fact.dag_positions_match
        && fact.transaction_positions_match
        && !fact.missing_primary_facts;
    if !primary_complete {
        return PbftFinalizationResumePlan {
            status: PbftFinalizationResumeStatus::MissingPrimaryFacts,
            duplicate_classified: true,
            complete: false,
            replay_actions: Vec::new(),
            error_code: "PBFT_FINALIZE_RESUME_MISSING_PRIMARY_FACTS".to_string(),
        };
    }

    if fact.dynamic_lambda_required && !fact.dynamic_lambda_persisted {
        let mut replay_actions = vec![PbftFinalizationRuntimeAction::ApplyDynamicLambda];
        if fact.final_chain_last_block < fact.block_period {
            replay_actions.push(PbftFinalizationRuntimeAction::FinalizeFinalChain);
            if !fact.executed_status_persisted {
                replay_actions.push(PbftFinalizationRuntimeAction::PersistExecutedStatus);
            }
            replay_actions.push(PbftFinalizationRuntimeAction::SetExecutedFlag);
            replay_actions.push(PbftFinalizationRuntimeAction::AdvancePeriod);
            if fact.pillar_post_processing_required {
                replay_actions.push(PbftFinalizationRuntimeAction::ProcessPillarBlock);
            }
        } else if !fact.executed_status_persisted && !fact.pillar_post_processing_required {
            replay_actions.push(PbftFinalizationRuntimeAction::PersistExecutedStatus);
            replay_actions.push(PbftFinalizationRuntimeAction::SetExecutedFlag);
        }
        return PbftFinalizationResumePlan {
            status: PbftFinalizationResumeStatus::NeedsDynamicLambdaPersistence,
            duplicate_classified: true,
            complete: false,
            replay_actions,
            error_code: "PBFT_FINALIZE_RESUME_NEEDS_DYNAMIC_LAMBDA".to_string(),
        };
    }

    if fact.final_chain_last_block < fact.block_period {
        let mut replay_actions = Vec::new();
        replay_actions.push(PbftFinalizationRuntimeAction::FinalizeFinalChain);
        if !fact.executed_status_persisted {
            replay_actions.push(PbftFinalizationRuntimeAction::PersistExecutedStatus);
        }
        replay_actions.push(PbftFinalizationRuntimeAction::SetExecutedFlag);
        replay_actions.push(PbftFinalizationRuntimeAction::AdvancePeriod);
        if fact.pillar_post_processing_required {
            replay_actions.push(PbftFinalizationRuntimeAction::ProcessPillarBlock);
        }
        return PbftFinalizationResumePlan {
            status: PbftFinalizationResumeStatus::NeedsFinalChainReplay,
            duplicate_classified: true,
            complete: false,
            replay_actions,
            error_code: "PBFT_FINALIZE_RESUME_NEEDS_FINAL_CHAIN_REPLAY".to_string(),
        };
    }

    if !fact.executed_status_persisted {
        if fact.pillar_post_processing_required {
            return PbftFinalizationResumePlan {
                status: PbftFinalizationResumeStatus::NeedsPillarPostProcessingReplay,
                duplicate_classified: true,
                complete: false,
                replay_actions: Vec::new(),
                error_code: "PBFT_FINALIZE_RESUME_PILLAR_POST_PROCESSING_NO_DURABLE_PROOF"
                    .to_string(),
            };
        }
        return PbftFinalizationResumePlan {
            status: PbftFinalizationResumeStatus::NeedsExecutedStatusPersistence,
            duplicate_classified: true,
            complete: false,
            replay_actions: vec![
                PbftFinalizationRuntimeAction::PersistExecutedStatus,
                PbftFinalizationRuntimeAction::SetExecutedFlag,
            ],
            error_code: "PBFT_FINALIZE_RESUME_NEEDS_EXECUTED_STATUS".to_string(),
        };
    }

    if fact.pillar_post_processing_required {
        return PbftFinalizationResumePlan {
            status: PbftFinalizationResumeStatus::NeedsPillarPostProcessingReplay,
            duplicate_classified: true,
            complete: false,
            replay_actions: Vec::new(),
            error_code: "PBFT_FINALIZE_RESUME_PILLAR_POST_PROCESSING_NO_DURABLE_PROOF".to_string(),
        };
    }

    PbftFinalizationResumePlan {
        status: PbftFinalizationResumeStatus::Complete,
        duplicate_classified: true,
        complete: true,
        replay_actions: Vec::new(),
        error_code: String::new(),
    }
}

/// Inspects durable storage facts for a duplicate PBFT block and returns a resume execution plan.
///
/// Inputs:
/// - `storage`: Rust storage handle containing finalized PBFT, DAG, transaction, lambda, and PBFT-manager rows.
/// - `write_set`: expected finalized-period write set for the duplicate block.
/// - `final_chain_last_block`: externally known durable FinalChain height.
///
/// Outputs:
/// - A `PbftFinalizationResumePlan` that classifies the durable duplicate state and lists only replay actions whose
///   need can be inferred from storage facts.
///
/// Invariants and edge behavior:
/// - Mutable PBFT-head payloads are not conflict-checked because startup may already have rebuilt the live PBFT chain
///   from that head.
/// - Immutable finalized rows are compared byte-for-byte against the expected canonical bytes.
/// - Storage/backend errors are returned as `Err`; missing or conflicting rows are encoded in the returned plan.
/// - The function does not mutate storage or live state.
pub fn inspect_pbft_finalization_resume(
    storage: &Storage,
    write_set: &PbftFinalizationStorageWriteIntent,
    final_chain_last_block: u64,
) -> Result<PbftFinalizationResumePlan> {
    let fact = inspect_pbft_finalization_resume_fact(storage, write_set, final_chain_last_block)?;
    Ok(plan_pbft_finalization_resume(fact))
}

/// Reads durable storage facts for duplicate-finalization resume classification.
///
/// Inputs are the same as `inspect_pbft_finalization_resume`. The output is the raw fact bundle consumed by
/// `plan_pbft_finalization_resume`, which is retained as a pure classifier seam for tests and future callers that
/// already sourced storage facts elsewhere.
///
/// Missing rows set `missing_primary_facts`; mismatched immutable rows set `conflicting_primary_facts`. Dynamic-lambda
/// and executed-status facts are considered persisted when the accepted write set did not require those rows.
pub fn inspect_pbft_finalization_resume_fact(
    storage: &Storage,
    write_set: &PbftFinalizationStorageWriteIntent,
    final_chain_last_block: u64,
) -> Result<PbftFinalizationResumeFact> {
    let pbft_block_hash = write_set.pbft_block_hash;
    let period_key = write_set.block_period.to_le_bytes();
    let period_value = write_set.block_period.to_le_bytes();

    let pbft_period_value = storage.get_raw(Column::PbftBlockPeriod, pbft_block_hash.as_bytes())?;
    let block_in_chain = pbft_period_value.is_some();
    let pbft_period_mapping_matches = pbft_period_value.as_deref() == Some(period_value.as_slice());
    let mut missing_primary_facts = pbft_period_value.is_none();
    let mut conflicting_primary_facts = pbft_period_value.is_some() && !pbft_period_mapping_matches;

    let period_data_value = storage.get_raw(Column::PeriodData, &period_key)?;
    let period_data_matches =
        period_data_value.as_deref() == Some(write_set.period_data_rlp.as_slice());
    missing_primary_facts |= period_data_value.is_none();
    conflicting_primary_facts |= period_data_value.is_some() && !period_data_matches;

    let mut dag_positions_match = true;
    for write in &write_set.dag_block_period_writes {
        let hash = write.hash;
        let expected = block_position_rlp(write_set.block_period, write.position);
        match storage.get_raw(Column::DagBlockPeriod, hash.as_bytes())? {
            Some(actual) if actual == expected => {}
            Some(_) => {
                dag_positions_match = false;
                conflicting_primary_facts = true;
            }
            None => {
                dag_positions_match = false;
                missing_primary_facts = true;
            }
        }
    }

    let mut transaction_positions_match = true;
    for write in &write_set.transaction_location_writes {
        let hash = write.hash;
        let expected = block_position_rlp(write_set.block_period, write.position);
        match storage.get_raw(Column::TrxPeriod, hash.as_bytes())? {
            Some(actual) if actual == expected => {}
            Some(_) => {
                transaction_positions_match = false;
                conflicting_primary_facts = true;
            }
            None => {
                transaction_positions_match = false;
                missing_primary_facts = true;
            }
        }
    }

    let dynamic_lambda_persisted = if write_set.apply_dynamic_lambda_update {
        if write_set.persist_period_lambda {
            storage
                .get_raw(Column::PeriodLambda, &period_key)?
                .as_deref()
                == Some(&write_set.period_lambda.to_le_bytes())
        } else {
            true
        }
    } else {
        true
    };

    let executed_status_persisted = if write_set.persist_executed_pbft_status {
        storage
            .get_raw(Column::PbftMgrStatus, &[PBFT_MGR_STATUS_EXECUTED_BLOCK])?
            .as_deref()
            == Some(&[u8::from(write_set.executed_pbft_status)])
    } else {
        true
    };

    Ok(PbftFinalizationResumeFact {
        block_in_chain,
        block_period: write_set.block_period,
        final_chain_last_block,
        pbft_period_mapping_matches,
        period_data_matches,
        dag_positions_match,
        transaction_positions_match,
        missing_primary_facts,
        conflicting_primary_facts,
        dynamic_lambda_required: write_set.apply_dynamic_lambda_update,
        dynamic_lambda_persisted,
        executed_status_persisted,
        pillar_post_processing_required: write_set.process_pillar_block,
    })
}
