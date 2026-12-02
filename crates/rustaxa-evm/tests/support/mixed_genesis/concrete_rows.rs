//! Constructs concrete genesis from independent Go account, code, and storage rows.

use super::*;

/// Constructs genesis or an explicitly declared nonzero synthetic state.
pub(crate) fn construct_concrete(
    path: &Path,
    chain: &FinalChain,
    fixture: &Value,
    period: Option<FinalChainBlockNumber>,
) -> Result<ConcreteStateLifecycle> {
    let genesis = object(fixture, "genesis")?;
    let mut accounts = Vec::new();
    let mut code = BTreeMap::new();
    for row in array(object(genesis, "native_catalog")?, "accounts")? {
        if row.get("present") != Some(&Value::Bool(true)) {
            continue;
        }
        let address = fixed_hex(row, "address")?;
        let code_bytes = bytes(row, "code")?;
        let code_hash = optional_fixed_hex(row, "code_hash")?;
        ensure!(
            code_hash
                .map(|hash| keccak256(&code_bytes).0 == hash)
                .unwrap_or(code_bytes.is_empty()),
            "code hash disagrees with Go code for {}",
            hex::encode(address)
        );
        if let Some(hash) = code_hash {
            match code.entry(hash) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(code_bytes);
                }
                std::collections::btree_map::Entry::Occupied(entry) => ensure!(
                    entry.get() == &code_bytes,
                    "same Go code hash has conflicting bytes"
                ),
            }
        } else {
            ensure!(
                code_bytes.is_empty(),
                "code without a hash for {}",
                hex::encode(address)
            );
        }
        let record = record(
            nonce(row)?,
            BigUint::parse_bytes(string(row, "balance")?.as_bytes(), 10)
                .context("Go account balance is decimal")?,
            code_hash,
            number(row, "code_size")?,
        );
        if row.get("storage_root") == Some(&Value::Null) {
            ensure!(
                record.physical_rlp == bytes(row, "raw_account")?,
                "reconstructed Go empty-root account differs for {}: rust {}, Go {}",
                hex::encode(address),
                hex::encode(&record.physical_rlp),
                string(row, "raw_account")?
            );
        }
        accounts.push(ConcreteAccountMutation::Upsert { address, record });
    }
    let slots = array(object(genesis, "native_catalog")?, "slots")?;
    let mut storage = Vec::with_capacity(slots.len());
    let mut catalog = Vec::with_capacity(slots.len());
    for row in slots {
        if matches!(
            fixture.get("profile").and_then(Value::as_str),
            Some("synthetic_current" | "synthetic_mainnet_era")
        ) && row.get("present") == Some(&Value::Bool(false))
        {
            ensure!(
                bytes(row, "value")?.is_empty(),
                "absent genesis slot has bytes"
            );
            continue;
        }
        ensure!(
            row.get("present") == Some(&Value::Bool(true)),
            "genesis catalog has non-present slot"
        );
        let address = fixed_hex(row, "address")?;
        let key = ConcreteStorageKey(fixed_hex(row, "key")?);
        let value = bytes(row, "value")?;
        ensure!(!value.is_empty(), "live native catalog value is empty");
        storage.push(ConcreteStorageMutation {
            address,
            key,
            value: Some(value),
        });
        catalog.push(ConcreteStorageSlot {
            address,
            key: key.0,
        });
    }
    let batch = ConcreteStateMutationBatch {
        accounts,
        storage,
        code: code
            .into_iter()
            .map(|(code_hash, code)| ConcreteCodeInsertion { code_hash, code })
            .collect(),
    };
    if matches!(
        fixture["scenario"].as_str(),
        Some(
            "mainnet_second_distribution_followthrough"
                | "mainnet_second_distribution_reopen"
                | "mainnet_second_distribution_followthrough_recovery"
        )
    ) {
        ensure!(
            batch.storage.iter().all(|row| {
                let mut dpos = [0_u8; 20];
                dpos[19] = 0xfe;
                let mut slashing = [0_u8; 20];
                slashing[19] = 0xee;
                row.address == dpos || row.address == slashing
            }),
            "fresh bootstrap submitted ordinary storage"
        );
        ensure!(
            catalog.len() == batch.storage.len(),
            "fresh bootstrap catalog differs from submitted writes"
        );
        ensure!(batch.accounts.iter().all(|mutation| matches!(mutation,
            ConcreteAccountMutation::Upsert { record, .. } if record.account.storage_root.is_none())),
            "fresh bootstrap account carried storage root");
    }
    let concrete = if let Some(period) = period {
        ConcreteStateLifecycle::create_synthetic_exclusive(
            path,
            chain.concrete_chain_identity()?,
            period,
            batch,
            catalog,
        )?
    } else {
        ConcreteStateLifecycle::create_fresh_exclusive(
            path,
            chain.concrete_chain_identity()?,
            batch,
            catalog,
        )?
    };
    let computed_root = concrete.observation()?.committed.state_root;
    let observed_root = fixed_hex(genesis, "root")?;
    ensure!(
        computed_root == observed_root,
        "computed concrete genesis root {} differs from Go observer root {}",
        hex::encode(computed_root),
        hex::encode(observed_root)
    );
    Ok(concrete)
}

fn record(
    nonce: FinalChainNonce,
    balance: BigUint,
    code_hash: Option<[u8; 32]>,
    code_size: u64,
) -> ConcreteAccountRecord {
    let mut raw = RlpStream::new_list(5);
    raw.append(&nonce.to_bytes());
    let balance_bytes = if balance == BigUint::default() {
        Vec::new()
    } else {
        balance.to_bytes_be()
    };
    raw.append(&balance_bytes);
    // The writer derives this from the supplied logical raw slots.
    raw.append_empty_data();
    match code_hash {
        Some(hash) => raw.append(&hash.as_slice()),
        None => raw.append_empty_data(),
    };
    raw.append(&code_size);
    ConcreteAccountRecord {
        account: ConcreteAccount {
            nonce,
            balance: ConcreteAccountBalance::new(balance),
            storage_root: None,
            code_hash,
            code_size,
        },
        physical_rlp: raw.out().to_vec(),
    }
}
