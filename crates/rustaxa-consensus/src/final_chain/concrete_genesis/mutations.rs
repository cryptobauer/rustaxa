//! Converts period-zero balances, DPoS rows and fork code into authenticated trie inputs.

use super::*;
use rustaxa_storage::{
    ConcreteAccountMutation, ConcreteCodeInsertion, ConcreteStateMutationBatch,
    ConcreteStorageMutation, decode_physical_account,
};
use rustaxa_types::{concrete_lifecycle::ConcreteStorageSlot, concrete_state::ConcreteStorageKey};

/// Builds the account and storage mutations for the first concrete checkpoint.
/// The returned catalog contains exactly the storage keys written at genesis.
pub(crate) fn genesis_mutations(
    accounts: &HashMap<[u8; 20], Account>,
    dpos: &DposSnapshot,
    rewards: &FinalChainRewardsConfig,
) -> Result<(ConcreteStateMutationBatch, Vec<ConcreteStorageSlot>)> {
    let mut codes = BTreeMap::new();
    for update in rustaxa_types::native_code::code_updates(
        0,
        rewards.aspen_part_one_period.as_u64(),
        rewards.cornus_period.as_u64(),
        true,
        true,
    ) {
        codes.insert(update.address, update.code);
    }
    let addresses: BTreeSet<_> = accounts.keys().chain(codes.keys()).copied().collect();
    let mut batch = ConcreteStateMutationBatch::default();
    let mut bytecode = BTreeMap::new();
    for address in addresses {
        let account = accounts.get(&address);
        let balance = account.map(|a| *a.balance.as_u256()).unwrap_or_default();
        let nonce = account.map(|a| a.nonce.to_bytes()).unwrap_or_default();
        if balance.is_zero() && nonce.is_empty() && !codes.contains_key(&address) {
            continue;
        }
        let mut raw = rlp::RlpStream::new_list(5);
        raw.append(&nonce).append(&balance).append_empty_data();
        if let Some(code) = codes.get(&address) {
            let hash = concrete_storage_key(&[code]);
            bytecode.insert(hash, *code);
            raw.append(&hash.as_slice()).append(&(code.len() as u64));
        } else {
            raw.append_empty_data().append(&0_u64);
        }
        batch.accounts.push(ConcreteAccountMutation::Upsert {
            address,
            record: decode_physical_account(&raw.out())?,
        });
    }
    batch.code = bytecode
        .into_iter()
        .map(|(code_hash, code)| ConcreteCodeInsertion {
            code_hash,
            code: code.to_vec(),
        })
        .collect();
    let mut rows =
        canonical_concrete_precompile_storage(dpos, rewards.magnolia_period.is_genesis())?;
    // Go writes the counters only when registration or voting changes them.
    if dpos.validator_order.is_empty() {
        rows.remove(&(
            DPOS_CONTRACT_ADDRESS,
            concrete_storage_key(&[&[0, 5], &[1]]),
        ));
    }
    if dpos.total_vote_count == 0 {
        rows.remove(&(DPOS_CONTRACT_ADDRESS, concrete_storage_key(&[&[4]])));
    }
    let mut catalog = Vec::new();
    for ((address, key), values) in rows {
        if address != DPOS_CONTRACT_ADDRESS {
            continue;
        }
        let value = values
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("missing genesis storage value"))?;
        if !value.is_empty() {
            catalog.push(ConcreteStorageSlot { address, key });
            batch.storage.push(ConcreteStorageMutation {
                address,
                key: ConcreteStorageKey(key),
                value: Some(value),
            });
        }
    }
    Ok((batch, catalog))
}
