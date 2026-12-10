//! Decode canonical concrete-state projections.

use super::*;

/// Decodes a canonical projection and rejects unknown versions, malformed
/// fields, non-DPoS storage, duplicate/unordered rows or calls, invalid
/// disposition, a mismatched catalog digest, and noncanonical RLP.
pub fn decode_concrete_state_projection(
    bytes: &[u8],
) -> anyhow::Result<FinalChainConcreteStateProjection> {
    decode_projection(bytes, true)
}

pub(crate) fn decode_trie_roots_projection(
    bytes: &[u8],
) -> anyhow::Result<FinalChainConcreteStateProjection> {
    decode_projection(bytes, false)
}

fn decode_projection(
    bytes: &[u8],
    allow_logical_effects: bool,
) -> anyhow::Result<FinalChainConcreteStateProjection> {
    let rlp = Rlp::new(bytes);
    ensure!(
        rlp.item_count()? == 13,
        "concrete projection must contain thirteen fields"
    );
    let version = match rlp.val_at::<u64>(0)? {
        FINAL_CHAIN_CONCRETE_PROJECTION_VERSION => FinalChainConcreteProjectionVersion::TrieRoots,
        2 if allow_logical_effects => FinalChainConcreteProjectionVersion::LogicalEffects,
        version => anyhow::bail!("unsupported concrete projection version {version}"),
    };
    let identity = decode_identity(&rlp.at(1)?)?;
    let generation = rlp.val_at(2)?;
    let plan_hash = fixed::<32>(&rlp.at(3)?, "projection plan hash")?;
    let prior_state = decode_state(&rlp.at(4)?)?;
    let post_transaction_state = decode_state(&rlp.at(5)?)?;
    let post_rewards_state = decode_state(&rlp.at(6)?)?;
    ensure!(
        prior_state.period.checked_add(1) == Some(post_transaction_state.period)
            && post_transaction_state.period == post_rewards_state.period,
        "concrete projection period lineage mismatch"
    );
    ensure!(
        prior_state.root != [0; 32]
            && post_transaction_state.root != [0; 32]
            && post_rewards_state.root != [0; 32],
        "concrete projection root missing"
    );

    let mut transaction_effects = Vec::new();
    for effect in rlp.at(7)?.iter() {
        ensure!(
            effect.item_count()? == 7,
            "concrete transaction effect must contain seven fields"
        );
        let index = effect.val_at(0)?;
        ensure!(
            index == transaction_effects.len() as u64,
            "concrete transaction effects are missing, duplicated, or unordered"
        );
        let intermediate_state = decode_state(&effect.at(3)?)?;
        ensure!(
            intermediate_state.period == post_transaction_state.period,
            "concrete transaction effect period mismatch"
        );
        let transaction_rlp = effect.val_at(1)?;
        let execution_result_rlp = effect.val_at(2)?;
        let accounts = decode_accounts(&effect.at(4)?)?;
        if version == FinalChainConcreteProjectionVersion::LogicalEffects {
            ensure!(
                intermediate_state.root == prior_state.root,
                "logical transaction effect predecessor root mismatch"
            );
            for account in &accounts {
                ensure!(
                    encode_logical_transaction_account(&account.raw_account_rlp)?
                        == account.raw_account_rlp,
                    "logical transaction account contains a storage root"
                );
            }
        }
        let transaction_effect = FinalChainConcreteTransactionEffect {
            index,
            transaction_rlp,
            execution_result_rlp,
            intermediate_state,
            accounts,
            storage: decode_storage(&effect.at(5)?)?,
            invocations: decode_invocations(&effect.at(6)?)?,
        };
        ensure!(
            !transaction_effect.transaction_rlp.is_empty(),
            "concrete transaction effect payload is empty"
        );
        ensure!(
            transaction_effect
                .invocations
                .iter()
                .all(|invocation| invocation.transaction_index == index),
            "concrete invocation transaction index does not match containing effect"
        );
        transaction_effects.push(transaction_effect);
    }

    let accounts = decode_accounts(&rlp.at(8)?)?;
    let storage = decode_storage(&rlp.at(9)?)?;
    let invocations = decode_invocations(&rlp.at(10)?)?;
    let concatenated = transaction_effects
        .iter()
        .flat_map(|effect| effect.invocations.iter().cloned())
        .collect::<Vec<_>>();
    ensure!(
        concatenated == invocations,
        "concrete invocation transcript does not match transaction effects"
    );
    for (sequence, invocation) in invocations.iter().enumerate() {
        ensure!(
            invocation.sequence == sequence as u64,
            "concrete invocation sequence is not contiguous from zero"
        );
    }
    let rewards_input = rlp.val_at(11)?;
    let catalog_hash = fixed::<32>(&rlp.at(12)?, "projection catalog hash")?;
    ensure!(
        catalog_hash == concrete_storage_catalog_hash(&storage),
        "concrete projection catalog hash mismatch"
    );

    let projection = FinalChainConcreteStateProjection {
        version,
        identity,
        generation,
        plan_hash,
        prior_state,
        post_transaction_state,
        post_rewards_state,
        transaction_effects,
        accounts,
        storage,
        invocations,
        rewards_input,
        catalog_hash,
    };
    ensure!(
        encode_concrete_state_projection(&projection) == bytes,
        "concrete projection is not canonical RLP"
    );
    Ok(projection)
}
