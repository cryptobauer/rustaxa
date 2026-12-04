//! Checks private execution of the signed proposal held at the snapshot head.

use super::*;
use crate::ProductionApplication;
use ethereum_types::H256;
use rustaxa_config::{StartupVersion, resolve_existing_node};
use rustaxa_storage::Column;
use std::str::FromStr;

#[test]
#[ignore = "requires the mainnet snapshot and a separate writable operator copy"]
fn imported_mainnet_candidate_matches_private_transfer_replay() -> Result<()> {
    let (primary, state_db) = open_snapshot()?;
    let proposal_hash =
        H256::from_str("76f6790af906c11091bde1c8c7105bb5a72357246c816b18b843ec606d9103e1")?;
    let proposal = primary
        .get_raw(Column::ProposedPbftBlocks, proposal_hash.as_bytes())?
        .expect("signed proposal");
    assert_eq!(rustaxa_types::keccak256(&proposal), proposal_hash);
    let block = block_context(&proposal)?;
    assert_eq!(block.period.as_u64(), 25_706_950);
    let head = identity(&primary, block.period.as_u64() - 1)?;
    let inputs = proposal_transactions(&primary, &proposal)?;
    let mut probe = ConcreteExecutionProbe::open_read_only(&state_db, head, head)?;
    let replay = replay_transfers(
        &primary,
        &mut probe,
        &block,
        inputs.iter().map(Vec::as_slice),
    )?;
    assert_eq!(replay.receipts.len(), 20);
    assert_eq!(replay.cumulative_gas, 420_000);
    let computed = probe.current_view()?.identity();
    eprintln!(
        "Post-transfer state root {} at period {}, gas {}",
        hex::encode(computed.state_root),
        computed.period.as_u64(),
        replay.cumulative_gas
    );
    drop(probe);
    drop(primary);

    let operator = PathBuf::from(
        env::var_os("RUSTAXA_MAINNET_OPERATOR_COPY")
            .expect("set RUSTAXA_MAINNET_OPERATOR_COPY to the isolated operator directory"),
    );
    assert_ne!(
        state_db.canonicalize()?,
        operator.join("data/db/state_db").canonicalize()?
    );
    assert_ne!(
        state_db.with_file_name("db").canonicalize()?,
        operator.join("data/db/db").canonicalize()?
    );
    let mut args = ["config", "genesis", "wallet"]
        .map(|name| {
            let suffix = if name == "config" { "toml" } else { "json" };
            format!(
                "--{name}={}",
                operator.join(format!("{name}.{suffix}")).display()
            )
        })
        .to_vec();
    args.push(format!("--data-dir={}", operator.join("data").display()));
    let mut selected = resolve_existing_node(
        &mut args,
        operator.to_str().unwrap(),
        4,
        StartupVersion {
            schema_major: 1,
            schema_minor: 2,
            major: 1,
            minor: 14,
            patch: 1,
            network: 6,
        },
    )?
    .expect("mainnet operator startup");
    let application = ProductionApplication::open_startup(*selected.take_production_startup()?)?;
    let query = application.query_client();
    assert_eq!(query.final_chain_last_block_number()?, head.period.as_u64());
    eprintln!("Opened the mainnet operator at the finalized head");
    let prepared = application.prepare_transition(&proposal)?;
    eprintln!(
        "Prepared the signed candidate at period {}",
        computed.period.as_u64()
    );
    assert_eq!(prepared.next_identity(), computed);
    assert_eq!(prepared.results().count(), inputs.len());
    let mut gas = 0;
    for (((tx, result), input), receipt) in prepared.results().zip(inputs).zip(replay.receipts) {
        assert_eq!(tx.hash, rustaxa_types::keccak256(&input).0);
        gas += crate::result_codec::gas_used(result);
        assert_eq!(
            prepared::publication_result(tx, result, gas).receipt_rlp,
            receipt
        );
    }
    assert!(matches!(
        application.check_stored_proposal_for_vote(&proposal, &[0xc0])?,
        Some(rustaxa_consensus::ProposalExecutionCheck::Unavailable(_))
    ));
    match application.check_stored_proposal_for_vote(&proposal, &proposal)? {
        Some(rustaxa_consensus::ProposalExecutionCheck::Checked(_)) => {}
        Some(rustaxa_consensus::ProposalExecutionCheck::Unavailable(reason)) => {
            anyhow::bail!("Candidate execution unavailable: {reason:?}");
        }
        _ => anyhow::bail!("The voting scheduler did not accept the candidate"),
    }
    eprintln!("The voting scheduler checked the signed candidate");
    assert_eq!(query.final_chain_last_block_number()?, head.period.as_u64());
    Ok(())
}

fn proposal_transactions(primary: &Storage, proposal: &[u8]) -> Result<Vec<Vec<u8>>> {
    let order = [
        H256::from_str("2d38e144534dc908ae8189eac16c23b0e16d5299d5761c40b7dfb3c0046e241b")?,
        H256::from_str("03a283bb3e67915a16631f8b51706bab24231ba8b67a8a497515d6ad2b858b50")?,
    ];
    let mut order_rlp = rlp::RlpStream::new_list(1);
    order_rlp.append_list(&order);
    assert_eq!(
        rustaxa_types::keccak256(&order_rlp.out()),
        rlp::Rlp::new(proposal).val_at::<H256>(2)?
    );
    let mut inputs = Vec::new();
    let mut hashes = BTreeSet::new();
    let mut previous = None;
    for hash in order {
        let dag = primary.dag().by_hash_rlp(hash)?;
        assert_eq!(rustaxa_types::keccak256(&dag), hash);
        for tx_hash in rlp::Rlp::new(&dag).list_at::<H256>(5)? {
            assert!(hashes.insert(tx_hash));
            assert!(!primary.transaction().finalized(tx_hash)?);
            let tx = primary
                .transaction()
                .rlp(tx_hash)?
                .expect("pending transaction");
            assert_eq!(rustaxa_types::keccak256(&tx), tx_hash);
            let envelope = rustaxa_types::LegacyTransactionEnvelope::decode(&tx)?;
            if let Some((sender, nonce)) = previous {
                assert_eq!(sender, envelope.sender);
                assert!(nonce < envelope.nonce);
            }
            previous = Some((envelope.sender, envelope.nonce));
            inputs.push(tx);
        }
    }
    Ok(inputs)
}
