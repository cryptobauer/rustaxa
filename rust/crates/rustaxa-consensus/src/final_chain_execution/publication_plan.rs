//! Builds the exact external EVM publication and its stable storage payload.

use super::*;

/// Transaction publication fact derived from an external-EVM commit plan.
///
/// Each item maps one transaction hash to its finalized block position,
/// system-transaction marker, canonical transaction RLP, and canonical receipt
/// RLP. The transaction payload lets native publication persist system
/// transactions atomically with their location and receipt indexes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmTransactionPublication {
    pub transaction_hash: [u8; 32],
    pub position: FinalChainTransactionPosition,
    pub is_system: bool,
    pub transaction_rlp: Vec<u8>,
    pub receipt_rlp: Vec<u8>,
}

/// Rewards-stat cache mutation to publish with an external-EVM block.
///
/// The external executor still distributes rewards through the C++ `StateAPI`,
/// but rewards-stat planning already runs through the Rust rewards runtime.
/// These fields carry only the storage cache mutation that must be committed
/// atomically with FinalChain block visibility.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmRewardsStatsUpdate {
    pub current_period: FinalChainBlockNumber,
    pub cache_current_period: bool,
    pub clear_cached_stats: bool,
    pub current_block_stats_rlp: Vec<u8>,
}

/// Optional proposal-period DAG-level boundary to publish with an external-EVM block.
///
/// C++ still owns temporary DAG anchor object materialization, but the derived
/// `(anchor level + max_levels_per_period) -> finalized period` storage row
/// belongs with the Rust FinalChain publication batch. `has_update` preserves
/// compatibility for publication plans and pending markers that do not carry an
/// anchor-derived mapping.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FinalChainProposalPeriodDagLevelUpdate {
    pub has_update: bool,
    pub level: u64,
}

/// Non-mutating publication plan for an external-EVM FinalChain block.
///
/// The plan materializes the stored-header RLP, legacy full header RLP, block
/// hash, receipt payloads, transaction index facts, system-transaction hash
/// list, optional proposal-period DAG-level mapping, and rewards-stat cache
/// mutation that Rust publishes in one storage batch after a safe external EVM
/// state lifecycle report. `plan_id` is a
/// deterministic hash of those publication facts and must be echoed by the
/// lifecycle report so stale staged-state decisions cannot be replayed across
/// blocks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmPublicationPlan {
    pub request_id: [u8; 32],
    pub plan_id: [u8; 32],
    pub period: FinalChainBlockNumber,
    pub block_hash: [u8; 32],
    pub block_header_rlp: Vec<u8>,
    pub stored_header_rlp: Vec<u8>,
    pub receipts_rlp: Vec<u8>,
    pub indexed_log_bloom: FinalChainLogBloom,
    pub system_transaction_hashes_rlp: Vec<u8>,
    pub transaction_publications: Vec<FinalChainExternalEvmTransactionPublication>,
    pub executed_dag_blocks: u64,
    pub executed_transactions: u64,
    pub proposal_period_dag_level_update: FinalChainProposalPeriodDagLevelUpdate,
    pub rewards_stats_update: FinalChainExternalEvmRewardsStatsUpdate,
    /// Rust-derived consensus projection validated against the native prefix
    /// of the concrete StateAPI receipt transcript.
    pub dpos_snapshot_rlp: Vec<u8>,
    /// Full synchronized native account snapshot derived from exact concrete
    /// per-transaction/final deltas. This must publish atomically with the block.
    pub account_snapshot_rlp: Vec<u8>,
    pub concrete_marker_rlp: Vec<u8>,
    pub concrete_projection_rlp: Vec<u8>,
    pub concrete_projection_hash: [u8; 32],
    pub concrete_provenance_rlp: Vec<u8>,
    pub error_code: String,
}

/// Result of applying an external-EVM publication plan to FinalChain storage.
///
/// The report is returned only by the explicit publication API. It does not
/// execute EVM or interact with `StateAPI`; it records whether the Rust-owned
/// FinalChain batch applied, was already present, or was rejected before any
/// storage mutation. Applied/already-applied reports carry the absolute
/// execution counters persisted by Rust storage after the publication. Snapshot
/// status fields intentionally distinguish persisted snapshots from facts that
/// remain unavailable at the accepted external-EVM boundary; callers must not
/// treat unavailable account snapshots as current account state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmPublicationReport {
    pub request_id: [u8; 32],
    pub plan_id: [u8; 32],
    pub period: FinalChainBlockNumber,
    pub block_hash: [u8; 32],
    pub executed_dag_block_count: u64,
    pub executed_transaction_count: u64,
    pub dpos_snapshot_status: u8,
    pub account_snapshot_status: u8,
    pub status: u8,
    pub error_code: String,
    /// Startup recovery requires the executor to discard exactly the staged
    /// StateAPI marker described by the following fields before retrying the
    /// same Rust recovery operation. False for every other report.
    pub recovery_discard_required: bool,
    pub recovery_request_id: [u8; 32],
    pub recovery_period: FinalChainBlockNumber,
    pub recovery_concrete_marker_rlp: Vec<u8>,
    pub recovery_marker_hash: [u8; 32],
    pub recovery_prior_state: FinalChainExternalEvmCommittedStateDescriptor,
    pub recovery_concrete_chain_identity: [u8; 32],
}

/// Result of auditing an external-EVM publication plan against storage.
///
/// The audit is read-only and is intended for parity and smoke coverage after
/// live publication or restart recovery. It checks that the Rust-owned
/// publication batch materialized the exact header, hash indexes, receipts,
/// transaction indexes, bloom index leaf, system-transaction hash row,
/// pending-marker state, and optional external committed-state descriptor
/// described by the plan.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExternalEvmPublicationAuditReport {
    pub request_id: [u8; 32],
    pub plan_id: [u8; 32],
    pub period: FinalChainBlockNumber,
    pub block_hash: [u8; 32],
    pub checked_fields: u64,
    pub status: u8,
    pub error_code: String,
}

/// Builds the external-EVM storage-publication facts without mutating storage.
///
/// This materializes header bytes, receipt bytes, transaction index facts,
/// system-transaction hash rows, a deterministic publication plan id, and
/// absolute execution counters. Successful planning advances the session to
/// external EVM lifecycle validation, but still does not publish storage or
/// touch `StateAPI`.
pub fn final_chain_execution_session_plan_external_evm_publication(
    final_chain: &FinalChain,
    session: &mut FinalChainExecutionSession,
) -> FinalChainExternalEvmPublicationPlan {
    if session.status != FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_PUBLICATION {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_PUBLICATION_UNEXPECTED".to_string();
        return rejected_external_evm_publication_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    let Some(evm_request) = session.evm_request.as_ref() else {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_PUBLICATION_WITHOUT_REQUEST".to_string();
        return rejected_external_evm_publication_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    };
    let Some(commit_plan) = session.external_evm_commit_plan.as_ref() else {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_PUBLICATION_WITHOUT_COMMIT_PLAN".to_string();
        return rejected_external_evm_publication_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    };
    match build_external_evm_publication_plan(
        final_chain,
        &session.request.pbft_block_rlp,
        &session.metadata,
        session.block_number,
        evm_request,
        commit_plan,
    ) {
        Ok(publication) => {
            session.external_evm_publication_plan = Some(publication.clone());
            session.status = FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_LIFECYCLE;
            session.error_code.clear();
            publication
        }
        Err(error) => {
            session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
            session.error_code = format!("FINAL_CHAIN_EVM_PUBLICATION_INVALID: {error:#}");
            rejected_external_evm_publication_plan(
                session.block_number,
                &session.metadata,
                session.error_code.clone(),
            )
        }
    }
}

/// Attaches the optional proposal-period DAG-level mapping to the session plan.
///
/// The C++ boundary supplies this fact from its temporary DAG anchor sidecar,
/// but Rust owns the publication plan identity and the eventual storage batch.
/// This must run before the external EVM state-commit request is derived so
/// lifecycle validation and storage publication cover the mapping row.
pub fn final_chain_execution_session_attach_external_evm_proposal_period_dag_level(
    session: &mut FinalChainExecutionSession,
    update: FinalChainProposalPeriodDagLevelUpdate,
) -> FinalChainExternalEvmPublicationPlan {
    if session.status != FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_LIFECYCLE {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_EVM_PROPOSAL_PERIOD_MAPPING_UNEXPECTED".to_string();
        return rejected_external_evm_publication_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    }
    let Some(mut publication_plan) = session.external_evm_publication_plan.take() else {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code =
            "FINAL_CHAIN_EVM_PROPOSAL_PERIOD_MAPPING_WITHOUT_PUBLICATION_PLAN".to_string();
        return rejected_external_evm_publication_plan(
            session.block_number,
            &session.metadata,
            session.error_code.clone(),
        );
    };

    publication_plan.proposal_period_dag_level_update = update;
    publication_plan.plan_id = final_chain_external_evm_publication_plan_id(&publication_plan);
    session.external_evm_publication_plan = Some(publication_plan.clone());
    publication_plan
}

pub(crate) fn build_external_evm_publication_plan(
    final_chain: &FinalChain,
    pbft_block_rlp: &[u8],
    _metadata: &rustaxa_types::PbftBlockMetadata,
    block_number: FinalChainBlockNumber,
    evm_request: &FinalChainEvmExecutionRequest,
    commit_plan: &FinalChainExternalEvmCommitPlan,
) -> Result<FinalChainExternalEvmPublicationPlan, anyhow::Error> {
    if commit_plan.error_code.is_empty() && commit_plan.request_id != evm_request.request_id {
        anyhow::bail!("external EVM publication request id mismatch");
    }
    if commit_plan.period != block_number {
        anyhow::bail!("external EVM publication period mismatch");
    }
    if commit_plan.encoded_receipts.len() != evm_request.transactions.len() {
        anyhow::bail!(
            "external EVM publication has {} receipts for {} transaction(s)",
            commit_plan.encoded_receipts.len(),
            evm_request.transactions.len()
        );
    }

    let parent_hash = final_chain
        .block_hash(final_chain.last_block_number_typed()?)?
        .map(|bytes| h256_from_slice(&bytes, "external EVM parent final-chain hash"))
        .transpose()?
        .unwrap_or_default();
    let stored_header = StoredFinalChainBlockHeader {
        parent_hash,
        state_root: H256::from(commit_plan.post_rewards_state_root),
        transactions_root: H256::from(commit_plan.transactions_root),
        receipts_root: H256::from(commit_plan.receipts_root),
        log_bloom: commit_plan.header_log_bloom,
        gas_used: commit_plan.gas_used,
        total_reward: rustaxa_types::DposTokenAmount::from(u256_from_big_endian(
            &commit_plan.total_reward,
        )),
    };
    let stored_header_rlp = StoredBlockHeaderRlpOwned::from(&stored_header);
    let full_header = LegacyBlockHeaderRlp::try_from(
        LegacyBlockHeaderRlpInput::new(
            StoredBlockHeaderRlp::new(stored_header_rlp.as_bytes()),
            final_chain.block_gas_limit().as_u64(),
            final_chain.genesis_timestamp(),
        )
        .block_number(block_number)
        .signed_pbft_block(SignedPbftBlockRlp::new(pbft_block_rlp)),
    )?;
    let block_hash = full_header.hash()?;
    let transaction_publications = evm_request
        .transactions
        .iter()
        .zip(commit_plan.encoded_receipts.iter())
        .map(|(transaction, receipt)| {
            Ok(FinalChainExternalEvmTransactionPublication {
                transaction_hash: transaction.hash,
                position: transaction.position,
                is_system: transaction.is_system,
                transaction_rlp: transaction.rlp.clone(),
                receipt_rlp: receipt.clone(),
            })
        })
        .collect::<Result<Vec<_>, anyhow::Error>>()?;
    let mut publication = FinalChainExternalEvmPublicationPlan {
        request_id: commit_plan.request_id,
        plan_id: [0; 32],
        period: block_number,
        block_hash: block_hash.into(),
        block_header_rlp: full_header.into_vec(),
        stored_header_rlp: stored_header_rlp.into_vec(),
        receipts_rlp: commit_plan.receipts_rlp.clone(),
        indexed_log_bloom: commit_plan.indexed_log_bloom,
        system_transaction_hashes_rlp: encode_system_transaction_hashes_rlp(
            evm_request
                .transactions
                .iter()
                .filter(|transaction| transaction.is_system)
                .map(|transaction| transaction.hash),
        ),
        transaction_publications,
        executed_dag_blocks: commit_plan.executed_dag_blocks,
        executed_transactions: commit_plan.executed_transactions,
        proposal_period_dag_level_update: FinalChainProposalPeriodDagLevelUpdate::default(),
        rewards_stats_update: FinalChainExternalEvmRewardsStatsUpdate::default(),
        dpos_snapshot_rlp: Vec::new(),
        account_snapshot_rlp: Vec::new(),
        concrete_marker_rlp: commit_plan.concrete_marker_rlp.clone(),
        concrete_projection_rlp: commit_plan.concrete_projection_rlp.clone(),
        concrete_projection_hash: commit_plan.concrete_projection_hash,
        concrete_provenance_rlp: commit_plan.concrete_provenance_rlp.clone(),
        error_code: String::new(),
    };
    publication.plan_id = final_chain_external_evm_publication_plan_id(&publication);
    Ok(publication)
}

pub(super) fn rejected_external_evm_publication_plan(
    block_number: FinalChainBlockNumber,
    _metadata: &rustaxa_types::PbftBlockMetadata,
    error_code: String,
) -> FinalChainExternalEvmPublicationPlan {
    FinalChainExternalEvmPublicationPlan {
        period: block_number,
        error_code,
        ..Default::default()
    }
}
