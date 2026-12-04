//! Applies account effects and validates native receipt, account, and reward parity.

use super::*;

impl FinalChain {
    /// Reads only the parent accounts that the block replay can observe or change.
    pub(super) fn projection_parent_accounts(
        &self,
        reader: &rustaxa_storage::ConcreteStateReader,
        identity: &FinalChainProjectionIdentity,
        transactions: &[FinalChainEvmTransactionInput],
        projection: &FinalChainConcreteStateProjection,
        context: &crate::native_projection_context::FinalChainNativeProjectionContext,
    ) -> Result<HashMap<[u8; 20], Account>> {
        use rustaxa_types::concrete_state::ConcreteStateRead;
        let parent = reader.identity();
        ensure!(
            parent.period.checked_next() == Some(identity.block_number)
                && parent.period.as_u64() == projection.prior_state.period
                && parent.state_root == projection.prior_state.root,
            "Imported account root differs from projection parent"
        );
        let mut addresses = BTreeSet::from([
            DPOS_CONTRACT_ADDRESS,
            SLASHING_CONTRACT_ADDRESS,
            identity.block_author,
        ]);
        addresses.extend(
            self.native_code_updates(identity.block_number, true)
                .iter()
                .map(|update| update.address),
        );
        for tx in transactions {
            addresses.insert(tx.sender);
            addresses.extend(tx.receiver);
        }
        for effect in &projection.transaction_effects {
            addresses.extend(effect.accounts.iter().map(|row| row.address));
        }
        addresses.extend(projection.accounts.iter().map(|row| row.address));
        for invocation in &context.invocations {
            addresses.extend(invocation.accounts.iter().map(|(address, _)| *address));
        }
        addresses.extend(context.rewards.accounts.iter().map(|(address, _)| *address));

        let mut accounts = HashMap::with_capacity(addresses.len());
        for address in addresses {
            if let Some(account) =
                account_queries::account_from_concrete_read(reader.account(address)?)?
            {
                accounts.insert(address, account);
            }
        }
        Ok(accounts)
    }
}

pub(super) fn apply_concrete_account_projection(
    accounts: &mut HashMap<[u8; 20], Account>,
    projection: &[FinalChainConcreteAccountProjection],
) -> Result<(), anyhow::Error> {
    for row in projection {
        if row.raw_account_rlp.is_empty() {
            accounts.remove(&row.address);
            continue;
        }
        let record = rustaxa_storage::decode_physical_account(&row.raw_account_rlp)?;
        accounts.insert(
            row.address,
            account_queries::account_from_concrete_record(record)?,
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
