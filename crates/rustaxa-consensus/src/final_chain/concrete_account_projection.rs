//! Applies account effects and validates native receipt, account, and reward parity.

use super::*;

pub(super) fn apply_concrete_account_projection(
    accounts: &mut HashMap<[u8; 20], Account>,
    projection: &[FinalChainConcreteAccountProjection],
) -> Result<(), anyhow::Error> {
    for row in projection {
        if row.raw_account_rlp.is_empty() {
            accounts.remove(&row.address);
            continue;
        }
        let account = Rlp::new(&row.raw_account_rlp);
        anyhow::ensure!(
            account.item_count()? == 5,
            "FINAL_CHAIN_CONCRETE_ACCOUNT_RLP_FIELD_COUNT_MISMATCH"
        );
        let optional_hash = |field: usize, name: &str| -> Result<[u8; 32], anyhow::Error> {
            let bytes = account.at(field)?.data()?;
            if bytes.is_empty() {
                Ok([0; 32])
            } else {
                decode_fixed_hash(&account.at(field)?, name)
            }
        };
        accounts.insert(
            row.address,
            Account {
                nonce: FinalChainNonce::from_bytes(account.at(0)?.data()?)?,
                balance: rustaxa_types::FinalChainAccountBalance::from_snapshot_bytes(
                    account.at(1)?.data()?,
                )?,
                storage_root_hash: optional_hash(2, "concrete account storage root")?,
                code_hash: optional_hash(3, "concrete account code hash")?,
                code_size: account.val_at(4)?,
            },
        );
    }
    Ok(())
}

/// Validates the StateAPI execution result for a Rust-supported top-level
/// envelope against the full native executor's receipt. Return bytes are tied
/// to the sole direct precompile invocation when present; nested invocations
/// are forbidden for a transaction whose receiver is itself a native leaf.
pub(super) fn validate_concrete_native_execution_result(
    effect: &crate::concrete_state_projection::FinalChainConcreteTransactionEffect,
    receipt: &NativeReceipt,
) -> Result<(), anyhow::Error> {
    let result = Rlp::new(&effect.execution_result_rlp);
    anyhow::ensure!(
        result.item_count()? == 6,
        "FINAL_CHAIN_CONCRETE_EXECUTION_RESULT_FIELD_COUNT_MISMATCH"
    );
    let code_retval: Vec<u8> = result.val_at(0)?;
    let new_contract = decode_address(&result.at(1)?, "concrete execution new contract")?;
    let mut logs = Vec::new();
    for raw_log in result.at(2)?.iter() {
        anyhow::ensure!(
            raw_log.item_count()? == 3,
            "FINAL_CHAIN_CONCRETE_EXECUTION_LOG_FIELD_COUNT_MISMATCH"
        );
        let mut topics = Vec::new();
        for topic in raw_log.at(1)?.iter() {
            topics.push(decode_fixed_hash(&topic, "concrete execution log topic")?);
        }
        logs.push(ReceiptLog {
            address: decode_address(&raw_log.at(0)?, "concrete execution log address")?,
            topics,
            data: raw_log.val_at(2)?,
        });
    }
    let gas_used: u64 = result.val_at(3)?;
    let execution_error: String = result.val_at(4)?;
    let consensus_error: String = result.val_at(5)?;
    let status = u8::from(execution_error.is_empty() && consensus_error.is_empty());
    anyhow::ensure!(
        status == receipt.status_code,
        "FINAL_CHAIN_CONCRETE_NATIVE_STATUS_MISMATCH"
    );
    anyhow::ensure!(
        gas_used == receipt.gas_used.as_u64(),
        "FINAL_CHAIN_CONCRETE_NATIVE_GAS_MISMATCH"
    );
    anyhow::ensure!(
        logs == receipt.logs,
        "FINAL_CHAIN_CONCRETE_NATIVE_LOG_MISMATCH"
    );
    anyhow::ensure!(
        new_contract == [0; 20] && receipt.new_contract_address.is_none(),
        "FINAL_CHAIN_CONCRETE_NATIVE_CONTRACT_ADDRESS_MISMATCH"
    );
    anyhow::ensure!(
        effect.invocations.len() <= 1,
        "FINAL_CHAIN_CONCRETE_NATIVE_INVOCATION_COUNT_MISMATCH"
    );
    let expected_output = effect
        .invocations
        .first()
        .map(|invocation| invocation.output.as_slice())
        .unwrap_or_default();
    anyhow::ensure!(
        code_retval == expected_output,
        "FINAL_CHAIN_CONCRETE_NATIVE_OUTPUT_MISMATCH"
    );
    Ok(())
}

/// Requires every nonce/balance mutation claimed by StateAPI for a native
/// envelope to equal Rust's independently executed result. Code and storage
/// roots remain concrete-leaf facts and are applied only after this check.
pub(super) fn validate_concrete_native_account_effect(
    before: &HashMap<[u8; 20], Account>,
    expected: &HashMap<[u8; 20], Account>,
    projection: &[FinalChainConcreteAccountProjection],
) -> Result<(), anyhow::Error> {
    let projected_addresses = projection
        .iter()
        .map(|row| row.address)
        .collect::<BTreeSet<_>>();
    let mut projected = before.clone();
    apply_concrete_account_projection(&mut projected, projection)?;
    let addresses = before
        .keys()
        .chain(expected.keys())
        .chain(projected.keys())
        .copied()
        .collect::<BTreeSet<_>>();
    for address in addresses {
        let before_account = before.get(&address);
        let expected_account = expected.get(&address);
        let projected_account = projected.get(&address);
        let native_changed = before_account.map(|account| (&account.nonce, &account.balance))
            != expected_account.map(|account| (&account.nonce, &account.balance));
        anyhow::ensure!(
            !native_changed || projected_addresses.contains(&address),
            "FINAL_CHAIN_CONCRETE_NATIVE_ACCOUNT_EFFECT_MISSING"
        );
        anyhow::ensure!(
            expected_account.map(|account| (&account.nonce, &account.balance))
                == projected_account.map(|account| (&account.nonce, &account.balance)),
            "FINAL_CHAIN_CONCRETE_NATIVE_ACCOUNT_EFFECT_MISMATCH"
        );
    }
    Ok(())
}

/// Requires the concrete rewards leaf to report the exact minted amount Rust
/// independently planned. Transaction-fee rewards are deliberately excluded
/// because the legacy header field contains minted rewards only.
pub(super) fn validate_concrete_total_reward(
    reported: &[u8],
    expected: DposTokenAmount,
) -> Result<(), anyhow::Error> {
    anyhow::ensure!(
        DposTokenAmount::try_from_be_slice(reported)? == expected,
        "FINAL_CHAIN_CONCRETE_TOTAL_REWARD_MISMATCH"
    );
    Ok(())
}
