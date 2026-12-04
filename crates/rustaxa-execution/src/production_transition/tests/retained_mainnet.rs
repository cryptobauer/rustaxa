//! Replays the last retained transfer block against the mainnet state database.

use super::*;
use rustaxa_evm::{
    driver::execute_top_level_call, envelope::EnvelopeRules, journal::ExecutionJournal,
};
use rustaxa_storage::{ConcreteExecutionProbe, ConcreteStateReader, Config, Storage};
use rustaxa_types::{
    PbftBlockMetadata, StoredFinalChainBlockHeader,
    codec::rlp::{final_chain::StoredBlockHeaderRlp, pbft::SignedPbftBlockRlp},
    concrete_state::ConcreteStateRead,
};
use std::{env, path::PathBuf};

#[test]
#[ignore = "requires the mainnet snapshot at period 25706949"]
fn retained_mainnet_transfers_match_committed_state_and_receipts() -> Result<()> {
    let (primary, state_db) = open_snapshot()?;
    let period = 25_706_949;
    let prior = identity(&primary, period - 1)?;
    let head = identity(&primary, period)?;
    let mut probe = ConcreteExecutionProbe::open_read_only(&state_db, head, prior)?;
    let verified = ConcreteStateReader::open_read_only(&state_db, head)?;
    let period_bytes = primary.period().data_raw(period)?;
    let period_data = rlp::Rlp::new(&period_bytes);
    let transactions = period_data.at(3)?;
    let block = block_context(period_data.at(0)?.as_raw())?;
    assert_eq!(block.period, head.period);
    let replay = replay_transfers(
        &primary,
        &mut probe,
        &block,
        transactions.iter().map(|tx| tx.as_raw()),
    )?;
    let receipts_bytes = primary.period().receipt(period)?;
    let receipts = rlp::Rlp::new(&receipts_bytes);
    assert_eq!(replay.receipts.len(), 19);
    assert_eq!(receipts.item_count()?, replay.receipts.len());
    for (actual, expected) in replay.receipts.iter().zip(receipts.iter()) {
        assert_eq!(actual, expected.as_raw());
    }
    let view = probe.current_view()?;
    for address in &replay.touched {
        assert_eq!(
            view.account(*address)?,
            ConcreteStateRead::account(&verified, *address)?,
            "account {}",
            hex::encode(address)
        );
    }
    assert_eq!(replay.touched.len(), 20);
    assert_eq!(replay.cumulative_gas, 399_000);
    assert_eq!(view.identity(), head);
    Ok(())
}

fn open_snapshot() -> Result<(Storage, PathBuf)> {
    let snapshot = PathBuf::from(
        env::var_os("RUSTAXA_MAINNET_SNAPSHOT")
            .expect("set RUSTAXA_MAINNET_SNAPSHOT to the directory containing db and state_db"),
    );
    let state_db = snapshot.join("state_db");
    let primary = Storage::open_read_only(Config::new(snapshot))?;
    Ok((primary, state_db))
}

fn identity(primary: &Storage, height: u64) -> Result<ConcreteStateIdentity> {
    let raw = primary
        .final_chain()
        .block_header_raw(height)?
        .expect("retained header");
    let header = StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&raw))?;
    Ok(ConcreteStateIdentity {
        period: FinalChainBlockNumber::new(height),
        state_root: header.state_root.0,
    })
}

fn block_context(signed: &[u8]) -> Result<ExecutionBlockContext> {
    let pbft = PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(signed))?;
    Ok(ExecutionBlockContext {
        period: pbft.period.into(),
        author: pbft.author.0,
        timestamp: pbft.timestamp,
        gas_limit: 0x12c6_84c0.into(),
        chain_id: 841,
        difficulty: Default::default(),
    })
}

struct TransferReplay {
    touched: BTreeSet<[u8; 20]>,
    receipts: Vec<Vec<u8>>,
    cumulative_gas: u64,
}

fn replay_transfers<'a>(
    primary: &Storage,
    probe: &mut ConcreteExecutionProbe,
    block: &ExecutionBlockContext,
    transactions: impl Iterator<Item = &'a [u8]>,
) -> Result<TransferReplay> {
    let profile = ExecutionProfile::for_phase(InstructionPhase::Cacti);
    let mut receipts = Vec::new();
    let mut touched = BTreeSet::new();
    let mut cumulative_gas = 0;
    for (index, bytes) in transactions.enumerate() {
        let transaction =
            decode_legacy_input(u32::try_from(index)?.into(), bytes, LegacyInputKind::Signed)?;
        let receiver = transaction
            .receiver
            .expect("fixture only contains transfers");
        assert!(receiver[..19] != [0; 19] && transaction.input.is_empty());
        let view = probe.current_view()?;
        let mut journal = ExecutionJournal::new(view);
        assert_eq!(journal.account_metadata(receiver)?.code_size, 0);
        let result = execute_top_level_call(
            &mut journal,
            &Hashes(|n: FinalChainBlockNumber| {
                primary.final_chain().block_hash_by_number(n.as_u64())
            }),
            &Natives(|_, _| false, profile, true),
            block,
            &transaction,
            EnvelopeRules { cornus: true },
            profile,
        )?;
        cumulative_gas += crate::result_codec::gas_used(&result);
        let output = prepared::publication_result(&transaction, &result, cumulative_gas);
        receipts.push(output.receipt_rlp);
        let settled = journal.settle_transaction()?;
        drop(journal);
        assert!(
            settled.writes.ordinary_storage.is_empty() && settled.writes.raw_storage.is_empty()
        );
        touched.extend(settled.writes.accounts.iter().map(|write| write.address));
        probe.prepare_observer_phase(settlement_delta(settled.writes))?;
    }
    Ok(TransferReplay {
        touched,
        receipts,
        cumulative_gas,
    })
}

#[cfg(feature = "production_integration_test")]
mod candidate;

#[cfg(feature = "production_integration_test")]
#[test]
#[ignore = "requires the retained mainnet snapshot"]
fn retained_mainnet_claims_reproduce_receipts_and_state_roots() -> Result<()> {
    use super::dpos_replay::ReplayBlock;
    use ethereum_types::U256;
    use rustaxa_types::{FinalChainRewardsConfig, GenesisDposConfig};
    let (primary, path) = open_snapshot()?;
    let head = identity(&primary, 25_706_949)?;
    let amount = |hex| U256::from_str_radix(hex, 16).map(Into::into);
    let dpos = GenesisDposConfig {
        eligibility_balance_threshold: amount("69E10DE76676D0800000")?,
        vote_eligibility_balance_step: amount("3635C9ADC5DEA00000")?,
        validator_maximum_stake: amount("422CA8B0A00A4250000000")?,
        minimum_deposit: amount("3635C9ADC5DEA00000")?,
        delegation_delay: 5,
        commission_change_delta: 500,
        commission_change_frequency: 0x1c814,
        ..Default::default()
    };
    let rewards = FinalChainRewardsConfig {
        magnolia_period: 5_730_000.into(),
        phalaenopsis_period: 6_943_000.into(),
        fix_claim_all_block_num: 7_600_000.into(),
        fix_redelegate_block_num: 3_091_000.into(),
        aspen_part_two_period: 8_572_000.into(),
        cornus_period: 15_610_000.into(),
        cacti_period: 24_350_801.into(),
        ..Default::default()
    };
    for period in [25_705_545, 25_706_085, 25_706_627] {
        let data = primary.period().data_raw(period)?;
        let raw = rlp::Rlp::new(&data);
        let mut block = block_context(raw.at(0)?.as_raw())?;
        block.gas_limit = 0x7d2b_7500.into();
        let transactions: Vec<_> = raw.at(3)?.iter().map(|tx| tx.as_raw().to_vec()).collect();
        let stored = primary.period().receipt(period)?;
        let receipts = rlp::Rlp::new(&stored);
        let fixture = ReplayBlock {
            parent: identity(&primary, period - 1)?,
            delayed: identity(&primary, period - 6)?,
            rewards: rewards.clone(),
            dpos: dpos.clone(),
            ficus: 11_616_000.into(),
        };
        let (actual, results) = fixture.replay(
            &path,
            head,
            &block,
            &transactions,
            ExecutionProfile::for_phase(InstructionPhase::Cacti),
            true,
            false,
        )?;
        assert_eq!(results.len(), receipts.item_count()?);
        let mut gas = 0;
        let mut claims = 0;
        for (result, receipt) in results.iter().zip(receipts.iter()) {
            gas += crate::result_codec::gas_used(&result.result);
            let actual = prepared::publication_result(&result.transaction, &result.result, gas);
            assert_eq!(
                actual.receipt_rlp,
                receipt.as_raw(),
                "receipt at period {period}"
            );
            if result
                .transaction
                .input
                .starts_with(&[0xef, 0x5c, 0xfb, 0x8c])
            {
                assert_eq!(result.native.len(), 1);
                assert!(result.raw_writes > 0);
                claims += 1;
            }
        }
        assert_eq!(claims, 1);
        assert_eq!(actual, identity(&primary, period)?, "period {period}");
        eprintln!(
            "Period {period}: {} receipts, gas {gas}, state root {}",
            results.len(),
            hex::encode(actual.state_root)
        );
    }
    Ok(())
}
