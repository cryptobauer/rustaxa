//! Provides storage, guard, and period fixtures for manager finalization.

use super::*;

pub(super) struct RewardVoteCursorCommitStub {
    result: crate::pbft_vote_runtime::RewardVoteCursorCommitResult,
    pub(super) request: Mutex<Option<crate::pbft_vote_runtime::RewardVoteCursorCommitRequest>>,
}

pub(super) struct RewardVoteResetStageStub;

pub(super) struct BlockingRewardVoteResetStagePort {
    pub(super) prepared: std::sync::mpsc::Sender<()>,
    pub(super) dropped: std::sync::mpsc::Sender<()>,
}

pub(super) struct BlockingRewardVoteResetStageGuard {
    prepared: std::sync::mpsc::Sender<()>,
    dropped: std::sync::mpsc::Sender<()>,
}

impl Drop for BlockingRewardVoteResetStageGuard {
    fn drop(&mut self) {
        let _ = self.dropped.send(());
    }
}

type FinalizedTransactionRequest = (
    u64,
    u64,
    Vec<crate::transaction_service::TransactionServiceAccountNonceFact>,
    Vec<u8>,
);

pub(super) struct FinalizedTransactionStatusStub {
    pub(super) accepted_count: u64,
    pub(super) error: Option<&'static str>,
    pub(super) request: Mutex<Option<FinalizedTransactionRequest>>,
}

impl PbftFinalizedTransactionStatusPort for FinalizedTransactionStatusStub {
    fn update_finalized_transactions_from_period_data(
        &self,
        period: u64,
        retention_window: u64,
        account_nonce_facts: Vec<crate::transaction_service::TransactionServiceAccountNonceFact>,
        period_data_rlp: &[u8],
    ) -> Result<crate::transaction_service::TransactionServiceFinalizedStatusReport> {
        *self.request.lock().expect("request lock") = Some((
            period,
            retention_window,
            account_nonce_facts,
            period_data_rlp.to_vec(),
        ));
        if let Some(error) = self.error {
            return Err(anyhow!(error));
        }
        Ok(
            crate::transaction_service::TransactionServiceFinalizedStatusReport {
                removed_non_finalized: Vec::new(),
                queue_erased: Vec::new(),
                finalized_account_purged: Vec::new(),
                accepted_count: self.accepted_count,
            },
        )
    }
}

impl PbftRewardVoteCursorCommitPort for RewardVoteCursorCommitStub {
    fn commit_reward_vote_cursor(
        &self,
        request: crate::pbft_vote_runtime::RewardVoteCursorCommitRequest,
    ) -> Result<crate::pbft_vote_runtime::RewardVoteCursorCommitResult> {
        *self.request.lock().expect("request lock") = Some(request);
        Ok(self.result.clone())
    }
}

impl PbftRewardVoteResetStageGuard for RewardVoteResetStageStub {
    fn prepare_reward_votes_reset_stage(
        &self,
        _request: crate::pbft_vote_runtime::RewardVoteResetPrepareRequest,
    ) -> Result<PbftFinalizationStorageWriteStage> {
        Err(anyhow!("PBFT_TEST_UNEXPECTED_REWARD_VOTE_STAGE_REQUEST"))
    }
}

impl PbftRewardVoteResetStagePort for RewardVoteResetStageStub {
    type Guard<'a> = RewardVoteResetStageStub;

    fn lock_reward_votes(&self) -> Result<Self::Guard<'_>> {
        Ok(RewardVoteResetStageStub)
    }
}

impl PbftRewardVoteResetStageGuard for BlockingRewardVoteResetStageGuard {
    fn prepare_reward_votes_reset_stage(
        &self,
        _request: crate::pbft_vote_runtime::RewardVoteResetPrepareRequest,
    ) -> Result<PbftFinalizationStorageWriteStage> {
        self.prepared.send(()).expect("preparation signal sends");
        Ok(PbftFinalizationStorageWriteStage {
            stage: 4,
            has_reward_votes_reset: true,
            reward_votes_bundle_rlp: vec![0xc1, 0x01],
            ..Default::default()
        })
    }
}

impl PbftRewardVoteResetStagePort for BlockingRewardVoteResetStagePort {
    type Guard<'a> = BlockingRewardVoteResetStageGuard;

    fn lock_reward_votes(&self) -> Result<Self::Guard<'_>> {
        Ok(BlockingRewardVoteResetStageGuard {
            prepared: self.prepared.clone(),
            dropped: self.dropped.clone(),
        })
    }
}

pub(super) fn reward_vote_cursor_commit_stub(
    cursor: crate::pbft_vote_runtime::RewardVoteCursor,
    reset_generation: u64,
) -> RewardVoteCursorCommitStub {
    RewardVoteCursorCommitStub {
        result: crate::pbft_vote_runtime::RewardVoteCursorCommitResult {
            status: crate::pbft_vote_runtime::RewardVoteCursorCommitStatus::Applied,
            cursor,
            reset_generation,
            error_code: "",
        },
        request: Mutex::new(None),
    }
}

pub(super) fn unique_temp_dir(name: &str) -> PathBuf {
    crate::test_paths::new_path(name)
}

pub(super) fn finalization_sortition_services(
    name: &str,
) -> (PathBuf, PbftManagerService, DagTransactionService) {
    finalization_sortition_services_with_interval(name, 10)
}

pub(super) fn finalization_sortition_services_with_interval(
    name: &str,
    changing_interval: u16,
) -> (PathBuf, PbftManagerService, DagTransactionService) {
    let path = unique_temp_dir(name);
    let storage = Arc::new(Storage::new(Config::new(path.clone())).expect("storage opens"));
    let (manager, dag) = finalization_sortition_services_from_storage(storage, changing_interval);
    (path, manager, dag)
}

pub(super) fn finalization_sortition_services_from_storage(
    storage: Arc<Storage>,
    changing_interval: u16,
) -> (PbftManagerService, DagTransactionService) {
    let runtime =
        create_pbft_manager_runtime_from_storage(storage.as_ref(), storage_startup_fact())
            .expect("manager runtime restores");
    let chain = crate::pbft::chain::PbftChainService::restore(storage.clone())
        .expect("PBFT chain restores");
    let manager = PbftManagerService::new(runtime, storage.clone(), chain);
    let dag = DagTransactionService::restore(
        storage,
        DagTransactionServiceConfig {
            transaction: TransactionServiceConfig {
                queue_max_size: 16,
                gas_pricer_config: GasPricerConfig {
                    percentile: 50,
                    minimum_price: U256::one(),
                    history_blocks: 0,
                    is_light_node: false,
                    blocks_gas_pricer: false,
                },
                proposal_dag_gas_limit: 1_000_000,
            },
            dag: DagServiceConfig {
                genesis_hash: H256::repeat_byte(1),
                dag_expiry_limit: 32,
                max_levels_per_period: 100,
            },
            sortition: SortitionConfig {
                params: SortitionParams {
                    vrf: VrfParams {
                        threshold_upper: 0x100,
                    },
                    vdf: VdfParams {
                        difficulty_min: 1,
                        difficulty_max: 10,
                        difficulty_stale: 5,
                        lambda_bound: 100,
                    },
                },
                changes_count_for_average: 8,
                dag_efficiency_targets: (5_000, 10_000),
                changing_interval,
                computation_interval: changing_interval.min(5),
            },
        },
    )
    .expect("DAG transaction service restores");
    (manager, dag)
}

pub(super) fn install_sortition_commit_runtime(
    runtime: &mut PbftManagerRuntimeState,
    write_set: PbftFinalizationStorageWriteIntent,
) {
    runtime.finalization_runtime_plan = Some(PbftFinalizationPlan {
        finalize_block: true,
        anchor: PbftFinalizationAnchor::Anchored,
        executed_pbft_block: true,
        cleanup: PbftFinalizationCleanupIntent {
            persist_pbft_block_metadata: true,
            reset_reward_votes: true,
            set_dag_block_order: true,
            update_sortition_params: true,
            update_finalized_transactions_status: true,
            update_pbft_chain: true,
            clear_anchor_dag_cache: true,
            finalize_final_chain: true,
            maybe_update_dynamic_lambda: false,
            advance_period: true,
            process_pillar_block: false,
        },
        storage_write_intent: write_set,
        status: PbftFinalizationStatus::Accepted,
    });
    runtime.finalization_runtime_session = Some(start_pbft_finalization_runtime(
        &PbftFinalizationRuntimePlan {
            finalize_block: true,
            status: PbftFinalizationStatus::Accepted,
            actions: vec![
                PbftFinalizationRuntimeAction::CommitSortitionRuntime,
                PbftFinalizationRuntimeAction::CommitRewardVotesResetRuntime,
            ],
        },
    ));
}

pub(super) fn install_reward_votes_reset_runtime(
    runtime: &mut PbftManagerRuntimeState,
    write_set: PbftFinalizationStorageWriteIntent,
) {
    runtime.finalization_runtime_plan = Some(PbftFinalizationPlan {
        finalize_block: true,
        anchor: PbftFinalizationAnchor::Anchored,
        executed_pbft_block: true,
        cleanup: PbftFinalizationCleanupIntent {
            persist_pbft_block_metadata: true,
            reset_reward_votes: true,
            set_dag_block_order: true,
            update_sortition_params: true,
            update_finalized_transactions_status: true,
            update_pbft_chain: true,
            clear_anchor_dag_cache: true,
            finalize_final_chain: true,
            maybe_update_dynamic_lambda: false,
            advance_period: true,
            process_pillar_block: false,
        },
        storage_write_intent: write_set,
        status: PbftFinalizationStatus::Accepted,
    });
    runtime.finalization_runtime_session = Some(start_pbft_finalization_runtime(
        &PbftFinalizationRuntimePlan {
            finalize_block: true,
            status: PbftFinalizationStatus::Accepted,
            actions: vec![
                PbftFinalizationRuntimeAction::CommitRewardVotesResetRuntime,
                PbftFinalizationRuntimeAction::SetDagBlockOrder,
            ],
        },
    ));
}

pub(super) fn install_transaction_status_runtime(
    runtime: &mut PbftManagerRuntimeState,
    write_set: PbftFinalizationStorageWriteIntent,
) {
    runtime.finalization_runtime_plan = Some(PbftFinalizationPlan {
        finalize_block: true,
        anchor: PbftFinalizationAnchor::Anchored,
        executed_pbft_block: true,
        cleanup: PbftFinalizationCleanupIntent {
            persist_pbft_block_metadata: true,
            reset_reward_votes: true,
            set_dag_block_order: true,
            update_sortition_params: true,
            update_finalized_transactions_status: true,
            update_pbft_chain: true,
            clear_anchor_dag_cache: true,
            finalize_final_chain: true,
            maybe_update_dynamic_lambda: false,
            advance_period: true,
            process_pillar_block: false,
        },
        storage_write_intent: write_set,
        status: PbftFinalizationStatus::Accepted,
    });
    runtime.finalization_runtime_session = Some(start_pbft_finalization_runtime(
        &PbftFinalizationRuntimePlan {
            finalize_block: true,
            status: PbftFinalizationStatus::Accepted,
            actions: vec![
                PbftFinalizationRuntimeAction::UpdateFinalizedTransactions,
                PbftFinalizationRuntimeAction::UpdatePbftChain,
            ],
        },
    ));
}

pub(super) fn commit_reward_votes_reset_generation(runtime: &PbftManagerRuntimeState) -> u64 {
    let guard = runtime
        .storage
        .lock_extra_reward_votes()
        .expect("reward-vote storage lock remains healthy");
    guard
        .commit_reset_batch(runtime.storage.create_write_batch(), false)
        .expect("reward-vote reset commits")
}

pub(super) fn finalization_period_data(
    pivot: H256,
    unique_transactions: usize,
    dag_transaction_ref_counts: &[usize],
) -> Vec<u8> {
    let mut pbft_block = RlpStream::new_list(8);
    pbft_block.append(&H256::from_low_u64_be(1));
    pbft_block.append(&pivot);
    pbft_block.append(&H256::from_low_u64_be(2));
    pbft_block.append(&H256::from_low_u64_be(3));
    pbft_block.append(&1_u64);
    pbft_block.append(&123_u64);
    pbft_block.begin_list(0);
    pbft_block.append(&vec![0_u8; 65]);

    let ordered_transaction_hashes = RlpStream::new_list(0);
    let mut transaction_indexes = RlpStream::new_list(dag_transaction_ref_counts.len());
    for count in dag_transaction_ref_counts {
        transaction_indexes.begin_list(*count);
        for index in 0..*count {
            transaction_indexes.append(&index);
        }
    }
    let compact_blocks = RlpStream::new_list(0);
    let mut bundle = RlpStream::new_list(3);
    bundle.append_raw(&ordered_transaction_hashes.out(), 1);
    bundle.append_raw(&transaction_indexes.out(), 1);
    bundle.append_raw(&compact_blocks.out(), 1);

    let mut period_data = RlpStream::new_list(4);
    period_data.append_raw(&pbft_block.out(), 1);
    period_data.append_empty_data();
    period_data.append_raw(&bundle.out(), 1);
    period_data.begin_list(unique_transactions);
    for _ in 0..unique_transactions {
        period_data.append_empty_data();
    }
    period_data.out().to_vec()
}

pub(super) fn finalization_sortition_write_set(
    block_period: u64,
    null_anchor: bool,
    period_data_rlp: Vec<u8>,
) -> PbftFinalizationStorageWriteIntent {
    PbftFinalizationStorageWriteIntent {
        persist_pbft_head: true,
        persist_period_data: true,
        reset_reward_votes: false,
        update_sortition_params: true,
        apply_dynamic_lambda_update: false,
        persist_period_lambda: false,
        persist_executed_pbft_status: false,
        process_pillar_block: false,
        pbft_block_hash: H256::repeat_byte(7),
        pbft_head_hash: H256::repeat_byte(8),
        block_period,
        null_anchor,
        anchor_hash: if null_anchor {
            H256::zero()
        } else {
            H256::repeat_byte(4)
        },
        reward_vote_period: 0,
        reward_vote_round: 0,
        reward_vote_step: 0,
        reward_vote_block_hash: H256::zero(),
        period_lambda: 0,
        blocks_per_year: 0,
        rounds_count_dynamic_lambda: 0,
        dynamic_lambda: 0,
        executed_pbft_status: false,
        pbft_head_payload: Vec::new(),
        period_data_rlp,
        dag_block_period_writes: Vec::<PbftFinalizationPositionedHash>::new(),
        transaction_location_writes: Vec::<PbftFinalizationPositionedHash>::new(),
    }
}

pub(super) fn finalization_dag_block_rlp(pivot: H256, level: u64) -> Vec<u8> {
    let mut vdf = RlpStream::new_list(4);
    vdf.append(&vec![0x11_u8; 80]);
    vdf.append(&vec![0x22_u8]);
    vdf.append(&vec![0x33_u8]);
    vdf.append(&1_u16);
    let mut block = RlpStream::new_list(8);
    block.append(&pivot);
    block.append(&level);
    block.append(&0_u64);
    block.append(&vdf.out().to_vec());
    block.begin_list(0);
    block.begin_list(0);
    block.append(&&[0_u8; 65][..]);
    block.append(&0_u64);
    block.out().to_vec()
}

pub(super) fn install_owned_finalization_runtime(
    runtime: &mut PbftManagerRuntimeState,
    write_set: PbftFinalizationStorageWriteIntent,
    cleanup: PbftFinalizationCleanupIntent,
    executed_pbft_block: bool,
    actions: Option<Vec<PbftFinalizationRuntimeAction>>,
) {
    let plan = PbftFinalizationPlan {
        finalize_block: true,
        anchor: if write_set.null_anchor {
            PbftFinalizationAnchor::Null
        } else {
            PbftFinalizationAnchor::Anchored
        },
        executed_pbft_block,
        cleanup,
        storage_write_intent: write_set,
        status: PbftFinalizationStatus::Accepted,
    };
    let runtime_plan = actions
        .map(|actions| PbftFinalizationRuntimePlan {
            finalize_block: true,
            status: PbftFinalizationStatus::Accepted,
            actions,
        })
        .unwrap_or_else(|| crate::pbft::finalization::plan_pbft_finalization_runtime(&plan));
    runtime.finalization_runtime_session = Some(start_pbft_finalization_runtime(&runtime_plan));
    runtime.finalization_runtime_plan = Some(plan);
}

pub(super) fn finalization_start_plan(
    write_set: PbftFinalizationStorageWriteIntent,
) -> PbftFinalizationPlan {
    PbftFinalizationPlan {
        finalize_block: true,
        anchor: if write_set.null_anchor {
            PbftFinalizationAnchor::Null
        } else {
            PbftFinalizationAnchor::Anchored
        },
        executed_pbft_block: false,
        cleanup: PbftFinalizationCleanupIntent {
            update_sortition_params: true,
            ..empty_finalization_cleanup()
        },
        storage_write_intent: write_set,
        status: PbftFinalizationStatus::Accepted,
    }
}

pub(super) fn empty_finalization_cleanup() -> PbftFinalizationCleanupIntent {
    PbftFinalizationCleanupIntent {
        persist_pbft_block_metadata: false,
        reset_reward_votes: false,
        set_dag_block_order: false,
        update_sortition_params: false,
        update_finalized_transactions_status: false,
        update_pbft_chain: false,
        clear_anchor_dag_cache: false,
        finalize_final_chain: false,
        maybe_update_dynamic_lambda: false,
        advance_period: false,
        process_pillar_block: false,
    }
}
