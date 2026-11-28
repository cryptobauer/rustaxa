//! Encodes the external publication plan, reward update, and concrete commit intent.

use super::*;

pub(super) fn encode_external_evm_publication_plan(
    plan: &FinalChainExternalEvmPublicationPlan,
) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(21);
    stream.append(&plan.request_id.as_slice());
    stream.append(&plan.plan_id.as_slice());
    stream.append(&plan.period.as_u64());
    stream.append(&plan.block_hash.as_slice());
    stream.append(&plan.block_header_rlp);
    stream.append(&plan.stored_header_rlp);
    stream.append(&plan.receipts_rlp);
    stream.append(&plan.indexed_log_bloom.as_ref());
    stream.append(&plan.system_transaction_hashes_rlp);
    stream.begin_list(plan.transaction_publications.len());
    for publication in &plan.transaction_publications {
        stream.begin_list(5);
        stream.append(&publication.transaction_hash.as_slice());
        stream.append(&publication.position.as_u32());
        stream.append(&publication.is_system);
        stream.append(&publication.transaction_rlp);
        stream.append(&publication.receipt_rlp);
    }
    stream.append(&plan.executed_dag_blocks);
    stream.append(&plan.executed_transactions);
    stream.begin_list(2);
    stream.append(&plan.proposal_period_dag_level_update.has_update);
    stream.append(&plan.proposal_period_dag_level_update.level);
    stream.append_raw(
        &encode_external_evm_rewards_stats_update(&plan.rewards_stats_update),
        1,
    );
    stream.append(&plan.dpos_snapshot_rlp);
    stream.append(&plan.account_snapshot_rlp);
    stream.append(&plan.concrete_marker_rlp);
    stream.append(&plan.concrete_projection_rlp);
    stream.append(&plan.concrete_projection_hash.as_slice());
    stream.append(&plan.concrete_provenance_rlp);
    stream.append(&plan.error_code);
    stream.out().to_vec()
}

pub(super) fn decode_external_evm_publication_plan(
    rlp: &Rlp<'_>,
) -> Result<FinalChainExternalEvmPublicationPlan, anyhow::Error> {
    let item_count = rlp.item_count()?;
    if item_count != 21 {
        anyhow::bail!(
            "external EVM publication plan marker payload must contain twenty-one fields"
        );
    }
    let publications = rlp.at(9)?;
    let mut transaction_publications = Vec::with_capacity(publications.item_count()?);
    for index in 0..publications.item_count()? {
        let publication = publications.at(index)?;
        let publication_item_count = publication.item_count()?;
        if publication_item_count != 4 && publication_item_count != 5 {
            anyhow::bail!(
                "external EVM transaction publication marker payload must contain four or five fields"
            );
        }
        let is_system = publication.val_at(2)?;
        if publication_item_count == 4 && is_system {
            anyhow::bail!(
                "legacy external EVM system transaction publication marker has no recoverable canonical payload"
            );
        }
        transaction_publications.push(
            crate::final_chain_execution::FinalChainExternalEvmTransactionPublication {
                transaction_hash: decode_fixed_hash(
                    &publication.at(0)?,
                    "external EVM transaction publication hash",
                )?,
                position: FinalChainTransactionPosition::new(publication.val_at(1)?),
                is_system,
                transaction_rlp: if publication_item_count == 5 {
                    publication.val_at(3)?
                } else {
                    Vec::new()
                },
                receipt_rlp: publication.val_at(publication_item_count - 1)?,
            },
        );
    }
    let update = rlp.at(12)?;
    if update.item_count()? != 2 {
        anyhow::bail!(
            "external EVM proposal-period DAG-level marker payload must contain two fields"
        );
    }
    let proposal_period_dag_level_update =
        crate::final_chain_execution::FinalChainProposalPeriodDagLevelUpdate {
            has_update: update.val_at(0)?,
            level: update.val_at(1)?,
        };
    Ok(FinalChainExternalEvmPublicationPlan {
        request_id: decode_fixed_hash(&rlp.at(0)?, "external EVM publication request id")?,
        plan_id: decode_fixed_hash(&rlp.at(1)?, "external EVM publication plan id")?,
        period: FinalChainBlockNumber::from(rlp.val_at::<u64>(2)?),
        block_hash: decode_fixed_hash(&rlp.at(3)?, "external EVM publication block hash")?,
        block_header_rlp: rlp.val_at(4)?,
        stored_header_rlp: rlp.val_at(5)?,
        receipts_rlp: rlp.val_at(6)?,
        indexed_log_bloom: FinalChainLogBloom::try_from(rlp.at(7)?.data()?).map_err(|error| {
            anyhow::anyhow!("FINAL_CHAIN_EVM_PUBLICATION_INDEXED_LOG_BLOOM_INVALID_LENGTH: {error}")
        })?,
        system_transaction_hashes_rlp: rlp.val_at(8)?,
        transaction_publications,
        executed_dag_blocks: rlp.val_at(10)?,
        executed_transactions: rlp.val_at(11)?,
        proposal_period_dag_level_update,
        rewards_stats_update: decode_external_evm_rewards_stats_update(&rlp.at(13)?)?,
        dpos_snapshot_rlp: rlp.val_at(14)?,
        account_snapshot_rlp: rlp.val_at(15)?,
        concrete_marker_rlp: rlp.val_at(16)?,
        concrete_projection_rlp: rlp.val_at(17)?,
        concrete_projection_hash: decode_fixed_hash(
            &rlp.at(18)?,
            "external EVM concrete projection hash",
        )?,
        concrete_provenance_rlp: rlp.val_at(19)?,
        error_code: rlp.val_at(20)?,
    })
}

pub(super) fn encode_external_evm_rewards_stats_update(
    update: &FinalChainExternalEvmRewardsStatsUpdate,
) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(4);
    stream.append(&update.current_period.as_u64());
    stream.append(&update.cache_current_period);
    stream.append(&update.clear_cached_stats);
    stream.append(&update.current_block_stats_rlp);
    stream.out().to_vec()
}

pub(super) fn decode_external_evm_rewards_stats_update(
    rlp: &Rlp<'_>,
) -> Result<FinalChainExternalEvmRewardsStatsUpdate, anyhow::Error> {
    if rlp.item_count()? != 4 {
        anyhow::bail!("external EVM rewards stats marker payload must contain four fields");
    }
    Ok(FinalChainExternalEvmRewardsStatsUpdate {
        current_period: FinalChainBlockNumber::from(rlp.val_at::<u64>(0)?),
        cache_current_period: rlp.val_at(1)?,
        clear_cached_stats: rlp.val_at(2)?,
        current_block_stats_rlp: rlp.val_at(3)?,
    })
}

pub(super) fn encode_external_evm_state_commit_intent(
    intent: &FinalChainExternalEvmStateCommitIntent,
) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(14);
    stream.append(&intent.request_id.as_slice());
    stream.append(&intent.plan_id.as_slice());
    stream.append(&intent.period.as_u64());
    stream.append(&intent.publication_block_hash.as_slice());
    stream.append(&intent.prior_state.period.as_u64());
    stream.append(&intent.prior_state.state_root.as_slice());
    stream.append(&intent.post_transaction_state_root.as_slice());
    stream.append(&intent.post_rewards_state_root.as_slice());
    stream.append(&intent.concrete_marker_rlp);
    stream.append(&intent.concrete_projection_rlp);
    stream.append(&intent.concrete_projection_hash.as_slice());
    stream.append(&intent.concrete_provenance_rlp);
    stream.append(&intent.status);
    stream.append(&intent.error_code);
    stream.out().to_vec()
}

pub(super) fn decode_external_evm_state_commit_intent(
    rlp: &Rlp<'_>,
) -> Result<FinalChainExternalEvmStateCommitIntent, anyhow::Error> {
    if rlp.item_count()? != 14 {
        anyhow::bail!(
            "external EVM state commit intent marker payload must contain fourteen fields"
        );
    }
    let post_rewards_state_root =
        decode_fixed_hash(&rlp.at(7)?, "external EVM state commit post-rewards root")?;
    Ok(FinalChainExternalEvmStateCommitIntent {
        // The process-local StateAPI epoch is deliberately excluded from the
        // durable publication marker. Recovery binds to the epoch observed
        // from the live owner instead of trusting serialized runtime identity.
        state_api_epoch: 0,
        request_id: decode_fixed_hash(&rlp.at(0)?, "external EVM state commit request id")?,
        plan_id: decode_fixed_hash(&rlp.at(1)?, "external EVM state commit plan id")?,
        period: FinalChainBlockNumber::from(rlp.val_at::<u64>(2)?),
        publication_block_hash: decode_fixed_hash(
            &rlp.at(3)?,
            "external EVM state commit publication block hash",
        )?,
        prior_state: FinalChainExternalEvmCommittedStateDescriptor {
            period: FinalChainBlockNumber::from(rlp.val_at::<u64>(4)?),
            state_root: decode_fixed_hash(&rlp.at(5)?, "external EVM state commit prior root")?,
        },
        post_transaction_state_root: decode_fixed_hash(
            &rlp.at(6)?,
            "external EVM state commit post-transaction root",
        )?,
        post_rewards_state_root,
        expected_state_root: post_rewards_state_root,
        concrete_marker_rlp: rlp.val_at(8)?,
        concrete_projection_rlp: rlp.val_at(9)?,
        concrete_projection_hash: decode_fixed_hash(
            &rlp.at(10)?,
            "external EVM state commit concrete projection hash",
        )?,
        concrete_provenance_rlp: rlp.val_at(11)?,
        status: rlp.val_at(12)?,
        error_code: rlp.val_at(13)?,
    })
}

pub(super) fn external_evm_rewards_stats_storage_update(
    update: &FinalChainExternalEvmRewardsStatsUpdate,
) -> Result<Option<FinalChainRewardsStatsUpdate<'_>>, anyhow::Error> {
    if update.cache_current_period && update.clear_cached_stats {
        anyhow::bail!("external EVM rewards stats cannot both cache and clear");
    }
    if !update.cache_current_period
        && !update.clear_cached_stats
        && update.current_block_stats_rlp.is_empty()
    {
        return Ok(None);
    }
    if update.current_period == FinalChainBlockNumber::GENESIS {
        anyhow::bail!("external EVM rewards stats period is missing");
    }
    if !update.cache_current_period && !update.current_block_stats_rlp.is_empty() {
        anyhow::bail!("external EVM rewards stats RLP supplied without cache flag");
    }
    if update.cache_current_period && update.current_block_stats_rlp.is_empty() {
        anyhow::bail!("external EVM rewards stats cache RLP is missing");
    }

    Ok(Some(FinalChainRewardsStatsUpdate {
        current_period: update.current_period.as_u64(),
        cache_current_period: update.cache_current_period,
        clear_cached_stats: update.clear_cached_stats,
        current_block_stats_rlp: update.current_block_stats_rlp.as_slice(),
    }))
}

pub(super) fn decode_u64_le(raw: &[u8], field: &str) -> Result<u64, anyhow::Error> {
    if raw.len() != std::mem::size_of::<u64>() {
        anyhow::bail!(
            "invalid {field} value size: expected {}, got {}",
            std::mem::size_of::<u64>(),
            raw.len()
        );
    }

    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(raw);
    Ok(u64::from_le_bytes(bytes))
}
