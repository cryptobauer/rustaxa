//! Publishes a signed devnet successor from a retained Taraxa store pair.

use super::*;
use crate::production_owner::fixture_tests::select_fixture;
use ethereum_types::{H160, U256};
use rustaxa_storage::{Column, StatusField};
use rustaxa_types::concrete_state::ConcreteStateIdentity;
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};
use rustaxa_types::transaction::{LegacyTransactionInput, LegacyTransactionSigner};
use std::path::Path;

fn retained_config(selected: &rustaxa_config::SelectedProductionConfig) -> Result<Vec<u8>> {
    let reference: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../tests/fixtures/node_configuration/qualified_devnet_identity.json"
    ))?;
    let genesis = hex::decode(reference["genesis_rlp"].as_str().context("genesis RLP")?)?;
    let config = rlp::Rlp::new(&genesis).at(4)?.at(2)?;
    let mut result = rlp::RlpStream::new_list(13);
    for index in 0..12 {
        result.append_raw(config.at(index)?.as_raw(), 1);
    }
    let validators = config.at(12)?;
    let selected_validators = &selected.bootstrap().final_chain_genesis_validators;
    assert_eq!(validators.item_count()?, selected_validators.len());
    result.begin_list(selected_validators.len());
    for (index, validator) in selected_validators.iter().enumerate() {
        let fields = validators.at(index)?;
        result.begin_list(7);
        for field in 0..7 {
            if field == 2 {
                result.append(&validator.vrf_key.as_slice());
            } else {
                result.append_raw(fields.at(field)?.as_raw(), 1);
            }
        }
    }
    Ok(result.out().to_vec())
}

mod handoff;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StoreCase {
    Fresh,
    MissingHints,
    ExternalAdvance,
}

fn check_native_gas(owner: &ProductionApplication, votes: u64) -> Result<u64> {
    use rustaxa_consensus::consensus_application_runtime::{
        ConsensusEffectId, DagGasEstimateInput, DagGasEstimateRequest,
    };
    use rustaxa_types::transaction::{LegacyTransactionInput, LegacyTransactionSigner};
    let data = vec![0xde, 0x8e, 0x4b, 0x50];
    let receiver = ethereum_types::H160::from_low_u64_be(0xfe);
    let signer = LegacyTransactionSigner::new(&[0x55; 32])?;
    let call = |height: u64| rustaxa_types::FinalChainCallRequest {
        block_number: height.into(),
        sender: signer.address().0,
        receiver: Some(receiver.0),
        value: Default::default(),
        gas_price: Default::default(),
        gas_limit: 1_000_000.into(),
        input: data.clone(),
    };
    assert_eq!(
        owner
            .query_client()
            .final_chain_native_call(call(u64::MAX))
            .unwrap_err()
            .to_string(),
        "Future block"
    );
    let outcome = owner.query_client().final_chain_native_call(call(2))?;
    assert!(outcome.code_err.is_empty(), "{}", outcome.code_err);
    assert!(
        outcome.consensus_err.is_empty(),
        "{}",
        outcome.consensus_err
    );
    assert_eq!(
        outcome.code_retval,
        ethereum_types::U256::from(votes).to_big_endian()
    );
    owner
        .inner
        .application
        .with_finalized_execution_state(2.into(), |state| {
            let tx = signer.sign(&LegacyTransactionInput {
                nonce: 6.into(),
                value: Default::default(),
                gas_price: Default::default(),
                gas: 1_000_000,
                data,
                receiver: Some(receiver),
                chain_id: state.chain_id(),
            })?;
            let request = DagGasEstimateRequest {
                effect_id: ConsensusEffectId {
                    generation: 1,
                    sequence: 1,
                },
                proposal_period: 2,
                transactions: vec![DagGasEstimateInput {
                    hash: rustaxa_types::keccak256(&tx).0,
                    transaction_rlp: tx,
                }],
            };
            let report = crate::production_dag_gas::estimate(state, &request)?;
            assert_eq!(report.estimates[0].gas_used, 41_272);
            assert_eq!(report.estimates[0].gas_used, outcome.gas_used.as_u64());
            Ok(outcome.gas_used.as_u64())
        })
}

#[test]
fn imported_owner_publishes_a_certified_successor_and_restores_its_root() -> Result<()> {
    let mut expected = None;
    let export = std::env::var_os("RUSTAXA_HANDOFF_EXPORT").map(std::path::PathBuf::from);
    for case in [
        StoreCase::Fresh,
        StoreCase::MissingHints,
        StoreCase::ExternalAdvance,
    ] {
        let root = tempfile::tempdir()?;
        let path = if let Some(export) = export.as_deref().filter(|_| case == StoreCase::Fresh) {
            std::fs::create_dir(export)?;
            std::fs::write(
                export.join("config.toml"),
                include_bytes!(
                    "../../../../../tests/fixtures/node_configuration/qualified_devnet.toml"
                ),
            )?;
            export
        } else {
            root.path()
        };
        let (selected, vrf) = funded_fixture(path)?;
        let storage_path = Path::new(&selected.bootstrap().storage_path).to_owned();
        let selected = Arc::new(selected);
        let owner = ProductionApplication::open(
            ProductionBootstrapConfig {
                selected: Arc::clone(&selected),
                concrete_path: storage_path.join("state_db"),
            },
            std::iter::once(vrf.as_slice()),
        )?;
        let first = candidate(&owner, &selected, [0x55; 32], 0, vrf, false)?;
        let first = owner.prepare_verified_certified_transition(&first.block, 1)?;
        owner.publish_verified_transition(first)?;
        drop(owner);
        handoff::verify_native_schema(&storage_path, &retained_config(&selected)?)?;
        let before_external = match case {
            StoreCase::ExternalAdvance => Some(handoff::Hints::read(&storage_path)?),
            StoreCase::MissingHints => {
                handoff::Hints::default().write(&storage_path, 1)?;
                None
            }
            StoreCase::Fresh => None,
        };
        let owner = open(&selected, &vrf)?;
        let second = candidate(&owner, &selected, [0x55; 32], 3, vrf, false)?;
        let prepared = owner.prepare_verified_certified_transition(&second.block, 1)?;
        let identity = prepared.next_identity();
        assert_eq!(owner.publish_verified_transition(prepared)?, identity);
        drop(owner);
        if let Some(hints) = before_external {
            // External writers advance the canonical rows and leave Rustaxa metadata untouched.
            hints.write(&storage_path, 2)?;
        }
        let owner = open(&selected, &vrf).with_context(|| format!("Reopen after {case:?}"))?;
        check_committed(&owner, &second.transactions, 2)?;
        let query = owner.query_client();
        let header = query.final_chain_block_by_number(2)?;
        assert_eq!(header.state_root, identity.state_root);
        let votes = query.final_chain_dpos_eligible_total_vote_count(2)?;
        assert!(votes > 0);
        let native_gas = check_native_gas(&owner, votes)?;
        drop(query);
        let amount = U256::from_big_endian(
            &selected
                .bootstrap()
                .final_chain_genesis_dpos_config
                .vote_eligibility_balance_step,
        );
        let (stake_identity, tx_hash) = publish_delegation(&owner, &selected, vrf, amount)
            .with_context(|| format!("Commit delegation with {case:?}"))?;
        drop(owner);
        let owner = open(&selected, &vrf)?;
        let query = owner.query_client();
        assert_eq!(query.final_chain_last_block_number()?, 3);
        let stake_header = query.final_chain_block_by_number(3)?;
        assert_eq!(stake_header.state_root, stake_identity.state_root);
        let stored_receipts = query.transaction_receipts_by_block_number(3)?;
        assert_eq!(stored_receipts.len(), 1);
        let receipt = query.transaction_receipt_by_hash(tx_hash)?;
        assert!(receipt.found && receipt.block_number == 3);
        assert_eq!(stored_receipts[0].receipt_rlp, receipt.receipt_rlp);
        let fields = rlp::Rlp::new(&receipt.receipt_rlp);
        assert_eq!(fields.val_at::<u8>(0)?, 1);
        assert!(fields.at(3)?.item_count()? > 0);
        drop(query);
        drop(owner);
        eprintln!(
            "Reopened certified period 3 with {case:?}, root {}",
            hex::encode(stake_identity.state_root)
        );
        let totals = verified_totals(&storage_path, stake_identity, identity)?;
        assert_eq!(totals.1, totals.0 + U256::one());
        assert_eq!(totals.3, totals.2 + amount);
        let outcome = (
            identity,
            votes,
            native_gas,
            header.receipts_root,
            header.gas_used,
            stake_identity,
            totals,
            receipt.receipt_rlp,
            stake_header.receipts_root,
        );
        if let Some(expected) = &expected {
            assert_eq!(&outcome, expected);
        } else {
            expected = Some(outcome);
        }
        let primary = Storage::open_read_only(Config::new(storage_path))?;
        assert_eq!(
            primary.final_chain().account_snapshot_raw(3)?.is_none(),
            case != StoreCase::Fresh
        );
        assert_eq!(
            primary.final_chain().dpos_snapshot_raw(3)?.is_none(),
            case != StoreCase::Fresh
        );
    }
    Ok(())
}

fn funded_fixture(path: &Path) -> Result<(rustaxa_config::SelectedProductionConfig, [u8; 64])> {
    select_fixture(path, true, |genesis| {
        // Fund the known signer for full vote steps and transaction fees.
        genesis["initial_balances"]["0xe1fae9b4fab2f5726677ecfa912d96b0b683e6a9"] =
            "0x2a5a058fc295ed000000".into();
    })
}

fn publish_delegation(
    owner: &ProductionApplication,
    selected: &rustaxa_config::SelectedProductionConfig,
    vrf: [u8; 64],
    amount: U256,
) -> Result<(ConcreteStateIdentity, [u8; 32])> {
    let params = selected.bootstrap();
    let mut data = vec![0x5c, 0x19, 0xa9, 0x5c];
    data.extend_from_slice(&[0; 12]);
    data.extend_from_slice(&params.final_chain_genesis_validators[0].address);
    let signer = LegacyTransactionSigner::new(&[0x55; 32])?;
    let nonce = owner
        .query_client()
        .finalized_account(None, signer.address().0)?
        .context("Missing delegation signer")?
        .nonce
        .as_u64()
        .context("Delegation signer nonce")?;
    let transaction = signer.sign(&LegacyTransactionInput {
        nonce: nonce.into(),
        value: amount,
        gas_price: selected.transaction_min_gas_price().max(1).into(),
        gas: 500_000,
        data,
        receiver: Some(H160::from_low_u64_be(0xfe)),
        chain_id: params.pbft_config.chain_id,
    })?;
    let hash = rustaxa_types::keccak256(&transaction);
    let candidate =
        candidate::candidate_with_transactions(owner, selected, vrf, vec![transaction])?;
    let prepared = owner.prepare_verified_certified_transition(&candidate.block, 1)?;
    let identity = prepared.next_identity();
    assert_eq!(owner.publish_verified_transition(prepared)?, identity);
    Ok((identity, hash.0))
}

fn verified_totals(
    path: &Path,
    head: ConcreteStateIdentity,
    parent: ConcreteStateIdentity,
) -> Result<(U256, U256, U256, U256)> {
    let reader = rustaxa_storage::ConcreteCheckpointReaders::open_read_only(
        path.join("state_db"),
        head,
        [parent, head],
    )?;
    let address = H160::from_low_u64_be(0xfe).0;
    let total = |id, field| -> Result<U256> {
        let key = ConcreteStorageKey(rustaxa_types::keccak256(&[field]).0);
        let read = reader
            .verify_storage_path_at(id, address, key)?
            .native_value(id, reader.storage_at(id, address, key))?;
        let ConcreteRead::Present(bytes) = read else {
            anyhow::bail!("Missing DPoS total {field}")
        };
        Ok(U256::from_big_endian(&bytes))
    };
    Ok((
        total(parent, 4)?,
        total(head, 4)?,
        total(parent, 5)?,
        total(head, 5)?,
    ))
}
