//! Creates transaction packing and verification queue fixtures.

use super::*;

pub(super) fn install_pack_session(root: &DagTransactionService, session_id: u64) -> Result<()> {
    let sortition_params = service_config().sortition.params;
    let frontier = DagFrontier {
        pivot: H256::repeat_byte(1),
        tips: Vec::new(),
    };
    let frontier_facts = DagProposerFrontierFacts {
        frontier: frontier.clone(),
        propose_level: 1,
        anchor: H256::repeat_byte(1),
        non_finalized_block_count: 0,
        non_finalized_min_difficulty: u32::MAX,
    };
    root.lock_dag()?.proposer_sessions.insert(
        session_id,
        DagProposerSession {
            action: DagProposerSessionAction::PackTransactions,
            begin_input: DagProposerSessionBeginInput {
                max_non_finalized_transactions: 100,
                dag_expiry_level_limit: 100,
                wallet_vrf_public_key: [2; 32],
                proposer_address: [4; 20],
                max_non_finalized_dag_blocks: 100,
                max_non_finalized_dag_blocks_low_difficulty: 50,
                max_retry_count: 20,
                proposal_weight_limit: 100_000,
                total_transaction_shards: 1,
                node_transaction_shard: 0,
                shard_period_interval: 10,
                pbft_gas_limit: 1_000_000,
                dag_gas_limit: 100_000,
                max_tips: 16,
            },
            transaction_observation: DagProposerTransactionObservation {
                transaction_pool_size: 1,
                non_finalized_transaction_count: 0,
            },
            observation: DagProposerObservation {
                frontier: frontier_facts.clone(),
                proposal_period_found: true,
                proposal_period: 0,
                period_block_hash_found: true,
                period_block_hash: H256::zero(),
                fingerprint: [5; 32],
            },
            attempt: DagProposerAttemptPlan {
                action: DAG_PROPOSER_ACTION_CONTINUE,
                reason_code: 0,
                frontier,
                anchor: H256::repeat_byte(1),
                proposal_level: 1,
                proposal_period_found: true,
                proposal_period: 0,
                last_finalized_period: 0,
                period_block_hash_found: true,
                period_block_hash: H256::zero(),
                vrf_input: Vec::new(),
                vote_count: 1,
                max_vote_count: 1,
                vdf_difficulty: 1,
                vdf_stale: false,
                old_proposal: false,
                update_retry_state: false,
                next_last_propose_level: 0,
                next_retry_count: 0,
                proposal_weight_limit: 100_000,
                total_transaction_shards: 1,
                node_transaction_shard: 0,
                shard_period_interval: 10,
            },
            retry_key: [2; 32],
            minimum_vdf_difficulty: 1,
            sortition_params,
            status: 0,
            reason_code: 0,
            return_value: false,
            update_retry_state: false,
            next_last_propose_level: 0,
            next_retry_count: 0,
            record_proposed_block: false,
            vdf_message: Vec::new(),
            vrf_proof: Vec::new(),
            selected_transaction_hashes: Vec::new(),
            transaction_gas_estimations: Vec::new(),
            selected_transactions: Vec::new(),
            vdf_rlp: Vec::new(),
            unsigned_intent: None,
            signed_intent: None,
            error_code: String::new(),
        },
    );
    Ok(())
}

pub(super) fn insert_pack_transaction(
    root: &DagTransactionService,
    signing_key: &SigningKey,
) -> Result<LegacyTransactionEnvelope> {
    let transaction_rlp = signed_legacy_transaction_rlp(signing_key);
    let envelope = LegacyTransactionEnvelope::decode(&transaction_rlp)?;
    root.lock_transaction()?.queue.insert(
        TransactionQueueEntry {
            hash: envelope.hash,
            sender: envelope.sender.context("test transaction sender")?,
            nonce: envelope.nonce,
            gas_price: envelope.gas_price,
            gas: envelope.gas,
            data_size: envelope.data.len() as u64,
            rlp: transaction_rlp,
            last_block_number: 0,
        },
        true,
    )?;
    Ok(envelope)
}

pub(super) fn insert_verify_transaction(
    root: &DagTransactionService,
    signing_key: &SigningKey,
) -> Result<LegacyTransactionEnvelope> {
    let transaction_rlp = signed_legacy_transaction_rlp(signing_key);
    let envelope = LegacyTransactionEnvelope::decode(&transaction_rlp)?;
    let sender = envelope.sender.context("test transaction sender")?;
    root.lock_transaction()?.queue.insert(
        TransactionQueueEntry {
            hash: envelope.hash,
            sender,
            nonce: envelope.nonce,
            gas_price: envelope.gas_price,
            gas: envelope.gas,
            data_size: envelope.data.len() as u64,
            rlp: transaction_rlp,
            last_block_number: 0,
        },
        true,
    )?;
    Ok(envelope)
}
