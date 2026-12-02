//! Encodes and validates the pending external EVM publication marker.

use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExternalEvmPendingPublicationMarker {
    pub(crate) marker_id: [u8; 32],
    pub(crate) plan: FinalChainExternalEvmPublicationPlan,
    pub(crate) state_commit_intent: FinalChainExternalEvmStateCommitIntent,
    pub(crate) post_execution_state_root: [u8; 32],
    pub(crate) post_rewards_state_root: [u8; 32],
    pub(crate) account_snapshot_status: u8,
}

pub(super) fn external_evm_pending_publication_marker_id(
    plan: &FinalChainExternalEvmPublicationPlan,
    intent: &FinalChainExternalEvmStateCommitIntent,
    post_execution_state_root: [u8; 32],
    post_rewards_state_root: [u8; 32],
    account_snapshot_status: u8,
) -> [u8; 32] {
    use tiny_keccak::{Hasher, Keccak};

    let mut hasher = Keccak::v256();
    hasher.update(b"rustaxa-final-chain-external-evm-pending-publication-v2");
    hasher.update(&plan.request_id);
    hasher.update(&plan.plan_id);
    hasher.update(&plan.period.as_u64().to_be_bytes());
    hasher.update(&plan.block_hash);
    hasher.update(&intent.request_id);
    hasher.update(&intent.plan_id);
    hasher.update(&intent.period.as_u64().to_be_bytes());
    hasher.update(&intent.publication_block_hash);
    hasher.update(&intent.prior_state.period.as_u64().to_be_bytes());
    hasher.update(&intent.prior_state.state_root);
    hasher.update(&intent.post_transaction_state_root);
    hasher.update(&intent.post_rewards_state_root);
    hasher.update(&post_execution_state_root);
    hasher.update(&post_rewards_state_root);
    hasher.update(&[account_snapshot_status]);
    let mut marker_id = [0u8; 32];
    hasher.finalize(&mut marker_id);
    marker_id
}

pub(crate) fn external_evm_pending_publication_marker(
    plan: FinalChainExternalEvmPublicationPlan,
    intent: FinalChainExternalEvmStateCommitIntent,
    post_execution_state_root: [u8; 32],
    post_rewards_state_root: [u8; 32],
) -> ExternalEvmPendingPublicationMarker {
    let account_snapshot_status = FINAL_CHAIN_EVM_PUBLICATION_SNAPSHOT_STATUS_AVAILABLE;
    ExternalEvmPendingPublicationMarker {
        marker_id: external_evm_pending_publication_marker_id(
            &plan,
            &intent,
            post_execution_state_root,
            post_rewards_state_root,
            account_snapshot_status,
        ),
        plan,
        state_commit_intent: intent,
        post_execution_state_root,
        post_rewards_state_root,
        account_snapshot_status,
    }
}

pub(super) fn reward_scheduler_publication_binding(
    marker: &ExternalEvmPendingPublicationMarker,
    state_api_epoch: u64,
) -> Result<FinalChainRewardSchedulerPublicationBinding, anyhow::Error> {
    anyhow::ensure!(
        state_api_epoch != 0,
        "FINAL_CHAIN_REWARD_SCHEDULER_RECOVERY_EPOCH_ZERO"
    );
    let concrete = decode_concrete_execution_marker(&marker.plan.concrete_marker_rlp)?;
    Ok(FinalChainRewardSchedulerPublicationBinding {
        request_id: marker.plan.request_id,
        expected_parent: marker.state_commit_intent.prior_state.period,
        period: marker.plan.period,
        state_api_epoch,
        concrete_database_id: concrete.identity.database_id,
        concrete_generation: concrete.generation,
        concrete_projection_hash: marker.plan.concrete_projection_hash,
        publication_plan_id: marker.plan.plan_id,
    })
}

pub(super) fn encode_external_evm_pending_publication_marker(
    marker: &ExternalEvmPendingPublicationMarker,
) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(7);
    stream.append(&EXTERNAL_EVM_PENDING_PUBLICATION_MARKER_VERSION);
    stream.append(&marker.marker_id.as_slice());
    stream.append_raw(&encode_external_evm_publication_plan(&marker.plan), 1);
    stream.append_raw(
        &encode_external_evm_state_commit_intent(&marker.state_commit_intent),
        1,
    );
    stream.append(&marker.post_execution_state_root.as_slice());
    stream.append(&marker.post_rewards_state_root.as_slice());
    stream.append(&marker.account_snapshot_status);
    stream.out().to_vec()
}

pub(super) fn decode_external_evm_pending_publication_marker(
    raw: &[u8],
) -> Result<ExternalEvmPendingPublicationMarker, anyhow::Error> {
    let rlp = Rlp::new(raw);
    let item_count = rlp.item_count()?;
    if item_count != 7 {
        anyhow::bail!("external EVM pending publication marker must contain seven fields");
    }
    let version: u64 = rlp.val_at(0)?;
    if version != EXTERNAL_EVM_PENDING_PUBLICATION_MARKER_VERSION {
        anyhow::bail!("external EVM pending publication marker version {version} is unsupported");
    }
    let marker_id = decode_fixed_hash(&rlp.at(1)?, "external EVM pending marker id")?;
    let plan = decode_external_evm_publication_plan(&rlp.at(2)?)?;
    let intent = decode_external_evm_state_commit_intent(&rlp.at(3)?)?;
    let post_execution_state_root =
        decode_fixed_hash(&rlp.at(4)?, "external EVM pending post-execution root")?;
    let post_rewards_state_root =
        decode_fixed_hash(&rlp.at(5)?, "external EVM pending post-rewards root")?;
    if intent.post_transaction_state_root != post_execution_state_root
        || intent.post_rewards_state_root != post_rewards_state_root
    {
        anyhow::bail!("external EVM pending publication lifecycle roots mismatch");
    }
    let account_snapshot_status = rlp.val_at(6)?;
    if account_snapshot_status != FINAL_CHAIN_EVM_PUBLICATION_SNAPSHOT_STATUS_AVAILABLE {
        anyhow::bail!(
            "external EVM pending publication account snapshot status {account_snapshot_status} is unsupported"
        );
    }
    let expected_marker_id = external_evm_pending_publication_marker_id(
        &plan,
        &intent,
        post_execution_state_root,
        post_rewards_state_root,
        account_snapshot_status,
    );
    if marker_id != expected_marker_id {
        anyhow::bail!("external EVM pending publication marker id mismatch");
    }
    Ok(ExternalEvmPendingPublicationMarker {
        marker_id,
        plan,
        state_commit_intent: intent,
        post_execution_state_root,
        post_rewards_state_root,
        account_snapshot_status,
    })
}
