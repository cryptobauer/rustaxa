//! Replay a retained mainnet payout using only finalized inputs and its parent state.
use super::*;
use crate::final_chain::native_session::frozen_eligibility::{
    EligibilityPolicy, FinalizedEligibility,
};
use crate::{
    FinalizedRewardsPeriodFact, RewardCertVoteFact, RewardDagBlockFact, RewardTransactionFact,
    RewardsFrequencyRule, RewardsStatsConfig, RewardsStatsRuntime, RewardsStatsStatus,
};
use anyhow::{Context, Result, ensure};
use rlp::Rlp;
use rustaxa_pbft_voting::validation::{InspectedPbftVote, PbftVoteValidationExternalFacts};
use rustaxa_storage::{
    ConcreteAccountMutation, ConcreteCheckpointReaders, ConcreteExecutionProbe,
    ConcreteObserverPhaseDelta, ConcreteStateReader, ConcreteStorageMutation,
};
use rustaxa_types::codec::rlp::{
    dag::{DagBlockRlp, FinalizedDagBlockBundleRlp},
    final_chain::StoredBlockHeaderRlp,
    pbft::SignedPbftBlockRlp,
};
use rustaxa_types::concrete_state::{ConcreteAccountBalance, execution::ConcreteExecutionRead};
use rustaxa_types::{
    DagBlock, LegacyTransactionEnvelope, PbftBlockMetadata, StoredFinalChainBlockHeader,
};
const PAYOUT: u64 = 25_706_800;

#[test]
#[ignore = "requires the read-only retained mainnet snapshot"]
fn retained_mainnet_payout_matches_finalized_root() -> Result<()> {
    let path = PathBuf::from(std::env::var("RUSTAXA_MAINNET_SNAPSHOT")?);
    let primary = Storage::open_read_only(Config::new(path.clone()))?;
    let state_db = path.join("state_db");
    let header = |height| -> Result<StoredFinalChainBlockHeader> {
        let raw = primary
            .final_chain()
            .block_header_raw(height)?
            .context("missing retained header")?;
        StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&raw))
    };
    let identity = |p: u64| -> Result<ConcreteStateIdentity> {
        Ok(ConcreteStateIdentity {
            period: p.into(),
            state_root: header(p)?.state_root.0,
        })
    };
    let head = identity(25_706_949)?;
    let parent = identity(PAYOUT - 1)?;
    let expected = identity(PAYOUT)?;
    let retained = (PAYOUT - 106..=PAYOUT)
        .chain([head.period.as_u64()])
        .map(identity)
        .collect::<Result<Vec<_>>>()?;
    let readers = Arc::new(ConcreteCheckpointReaders::open_read_only(
        &state_db, head, retained,
    )?);
    let config_reader = ConcreteStateReader::open_read_only(&state_db, head)?;
    let mut runtime = RewardsStatsRuntime::new(
        RewardsStatsConfig {
            committee_size: 1000,
            magnolia_period: 5_730_000,
            aspen_part_one_period: 8_118_000,
        },
        vec![RewardsFrequencyRule {
            from_period: 5_730_000,
            frequency: 100,
        }],
        vec![],
    )?;
    // These are the mainnet genesis values that affect this post-Cacti window.
    let forks = FinalChainRewardsConfig {
        committee_size: 1000,
        magnolia_period: 5_730_000.into(),
        aspen_part_one_period: 8_118_000.into(),
        aspen_part_two_period: 8_572_000.into(),
        cacti_period: 24_350_801.into(),
        max_block_author_reward_percent: 5,
        dag_proposers_reward_percent: 50,
        yield_percentage: 20,
        aspen_max_supply: U256::from_str_radix("26c62ad77dc602dae0000000", 16)?.into(),
        ..Default::default()
    };
    let mut rows = Vec::new();
    let mut vote_count = 0;
    for p in PAYOUT - 99..=PAYOUT {
        let bytes = primary.period().data_raw(p)?;
        let b = Rlp::new(&bytes);
        let pbft = PbftBlockMetadata::try_from(SignedPbftBlockRlp::new(b.at(0)?.as_raw()))?;
        assert_eq!(pbft.period, p);
        // PeriodData p holds the certificate for p-1, which uses eligibility at p-2.
        let queried = (p - 2).into();
        let config = config_reader
            .dpos_config_rlp_at(queried)?
            .context("missing retained DPoS config")?;
        let policy = EligibilityPolicy::from_config_rlp(&config, queried, &forks)?;
        let eligibility = FinalizedEligibility::new(readers.clone(), identity(policy.period)?)?;
        let total = eligibility.total_votes(&policy)?;
        let votes = verified_votes(&bytes, p, b.at(0)?.val_at(0)?, &eligibility, &policy, total)?;
        vote_count += votes.len();
        let receipts = primary.period().receipt(p)?;
        let transactions = transaction_facts(&bytes, &receipts)?;
        if p == PAYOUT {
            assert!(transactions.is_empty());
        }
        let lambda = primary
            .metadata()
            .period_lambda(p, true)?
            .context("missing period lambda")?;
        let fact = FinalizedRewardsPeriodFact {
            period: p,
            block_author: pbft.author,
            blocks_per_year: crate::pbft::finalization::calc_blocks_per_year(lambda, 400)
                .context("invalid period lambda")?,
            dpos_eligible_total_vote_count: total,
            transactions,
            dag_blocks: dag_facts(&bytes)?,
            cert_votes: votes,
        };
        let out = runtime.process_period(fact);
        ensure!(
            out.status == RewardsStatsStatus::Applied,
            "{}",
            out.error_code
        );
        rows = out.distribution_stats;
    }
    assert_eq!(rows.len(), 100);
    let mut probe = ConcreteExecutionProbe::open_read_only(&state_db, head, parent)?;
    let state = ConcreteCheckpointNativeStateRead::new(&readers, parent).unwrap();
    let mut scheduler = reward_scheduler::FinalChainRewardSchedulerRuntime::new(parent.period);
    scheduler.authorize_joint_startup(1, parent.period)?;
    scheduler.complete_recovery(1)?;
    let mut plan = plan(rows);
    plan.period = expected.period;
    plan.expected_prior_head = parent.period;
    plan.storage_update.current_period = expected.period;
    plan.storage_update.clear_cached_stats = true;
    let basis = scheduler.basis(1, parent.period, expected.period, plan.request_id)?;
    with_owned_reward_chain_setup(1, 1.into(), 1, 1, 100, 1.into(), |scratch| {
        let mut chain = Arc::try_unwrap(scratch).ok().unwrap();
        chain.rewards_config = forks;
        chain.rewards_stats_runtime.lock().unwrap().durable_head = parent.period;
        let mut batch = chain.storage.create_write_batch();
        chain
            .storage
            .batch_put_raw(
                &mut batch,
                rustaxa_storage::Column::FinalChainMeta,
                &FinalChain::DB_META_LAST_NUMBER.to_le_bytes(),
                &parent.period.as_u64().to_le_bytes(),
            )
            .unwrap();
        chain
            .storage
            .commit_write_batch_with_sync(batch, false)
            .unwrap();
        let result = finish_trie_rewards(
            &chain,
            plan.request_id,
            expected.period,
            basis,
            &plan,
            &state,
            &Default::default(),
        )
        .unwrap();
        assert_eq!(result.total_reward, header(PAYOUT).unwrap().total_reward);
        let record = custody_account(&readers, parent, &result.account_mutations).unwrap();
        let balance = record.account.balance.value().clone();
        let mut delta = ConcreteObserverPhaseDelta::default();
        delta.accounts.push(ConcreteAccountMutation::Upsert {
            address: DPOS_CONTRACT_ADDRESS,
            record,
        });
        let mut terminal = BTreeMap::new();
        for m in result.raw_mutations {
            let value = match m.operation {
                FinalChainNativeRawOperation::Put(ref bytes) => Some(bytes.as_bytes().to_vec()),
                FinalChainNativeRawOperation::Delete => None,
            };
            terminal.insert((m.address, m.key), value.clone());
            delta.storage.push(ConcreteStorageMutation {
                address: m.address,
                key: m.key,
                value,
            });
        }
        for ((address, key), value) in &terminal {
            assert_eq!(
                readers.storage_at(expected, *address, *key).unwrap(),
                value
                    .clone()
                    .map(ConcreteRead::Present)
                    .unwrap_or(ConcreteRead::Tombstone)
            );
        }
        eprintln!(
            "period {PAYOUT}, {vote_count} verified reward votes, {} ordered native writes, {} distinct slots, minted {}, custody {balance}",
            delta.storage.len(),
            terminal.len(),
            result.total_reward.as_u256()
        );
        probe.prepare_observer_phase(delta).unwrap();
        assert_eq!(probe.current_view().unwrap().identity(), expected);
        eprintln!(
            "confirmed finalized state root {:x}",
            ethereum_types::H256(expected.state_root)
        );
    });
    Ok(())
}

fn verified_votes(
    bytes: &[u8],
    period: u64,
    previous_block: ethereum_types::H256,
    eligibility: &FinalizedEligibility,
    policy: &EligibilityPolicy,
    total: u64,
) -> Result<Vec<RewardCertVoteFact>> {
    let mut votes = Vec::new();
    for raw in crate::consensus_query_api::pbft_cert_votes_from_period_data_bytes(period, bytes)? {
        let mut vote = InspectedPbftVote::from_rlp(&raw)?;
        let voter = vote.inspection().recovered_voter;
        assert_eq!(vote.inspection().period, period - 1);
        assert_eq!(vote.inspection().block_hash, previous_block);
        let fact = vote.validate(PbftVoteValidationExternalFacts {
            voter_dpos_ready: true,
            voter_dpos_vote_count: eligibility.validator_votes(voter.0, policy)?,
            total_dpos_ready: true,
            total_dpos_vote_count: total,
            future_dpos_state: false,
            unknown_error: false,
            vrf_key_ready: true,
            has_vrf_key: true,
            vrf_public_key: eligibility.vrf_key(voter.0)?.context("missing VRF key")?,
            strict_vrf: true,
            committee_size: 1000,
            number_of_proposers: 20,
            has_preverified_weight: false,
            preverified_weight: 0,
        })?;
        ensure!(
            fact.accepted && fact.weight_calculated,
            "invalid cert vote in {period}: {}",
            fact.error_code
        );
        votes.push(RewardCertVoteFact {
            voter,
            weight: fact.calculated_weight,
            period: period - 1,
        });
    }
    Ok(votes)
}

fn custody_account(
    readers: &ConcreteCheckpointReaders,
    parent: ConcreteStateIdentity,
    mutations: &[FinalChainNativeOrdinaryMutation],
) -> Result<rustaxa_types::concrete_state::ConcreteAccountRecord> {
    let ConcreteRead::Present(mut record) = readers.account_at(parent, DPOS_CONTRACT_ADDRESS)?
    else {
        panic!("missing DPoS account")
    };
    let mut balance = BigInt::from(record.account.balance.value().clone());
    for mutation in mutations {
        match mutation {
            FinalChainNativeOrdinaryMutation::BalanceReplace {
                address,
                expected,
                replacement,
                ..
            } => {
                assert_eq!(*address, DPOS_CONTRACT_ADDRESS);
                assert_eq!(*expected, balance);
                balance = replacement.clone();
            }
            FinalChainNativeOrdinaryMutation::Touch { address, .. } => {
                assert_eq!(*address, DPOS_CONTRACT_ADDRESS)
            }
            _ => panic!("unexpected reward account mutation"),
        }
    }
    let prior_rlp = Rlp::new(&record.physical_rlp);
    let mut row = rlp::RlpStream::new_list(5);
    row.append_raw(prior_rlp.at(0)?.as_raw(), 1);
    row.append(
        &balance
            .to_biguint()
            .context("negative DPoS custody balance")?
            .to_bytes_be(),
    );
    for i in 2..5 {
        row.append_raw(prior_rlp.at(i)?.as_raw(), 1);
    }
    record.account.balance = ConcreteAccountBalance::new(
        balance
            .to_biguint()
            .context("negative DPoS custody balance")?,
    );
    record.physical_rlp = row.out().to_vec();
    Ok(record)
}

fn transaction_facts(period_data: &[u8], receipts: &[u8]) -> Result<Vec<RewardTransactionFact>> {
    let transactions = Rlp::new(period_data).at(3)?;
    let receipts = Rlp::new(receipts);
    ensure!(transactions.item_count()? == receipts.item_count()?);
    transactions
        .iter()
        .zip(receipts.iter())
        .map(|(transaction, receipt)| {
            let envelope = LegacyTransactionEnvelope::decode(transaction.as_raw())?;
            ensure!(receipt.item_count()? == 5);
            Ok(RewardTransactionFact {
                hash: envelope.hash,
                gas_price: envelope.gas_price,
                gas_used: FinalChainGas::new(receipt.val_at(1)?),
            })
        })
        .collect()
}

fn dag_facts(period_data: &[u8]) -> Result<Vec<RewardDagBlockFact>> {
    let dag_bundle = Rlp::new(period_data).at(2)?;
    if dag_bundle.is_empty() {
        return Ok(Vec::new());
    }
    let bundle = FinalizedDagBlockBundleRlp::new(dag_bundle.as_raw());
    (0..dag_bundle.at(2)?.item_count()?)
        .map(|position| {
            let canonical = bundle.canonical_block_rlp(position)?;
            let block = DagBlock::try_from(DagBlockRlp::new(&canonical))?;
            Ok(RewardDagBlockFact {
                author: block
                    .recover_sender()
                    .context("DAG author recovery failed")?,
                difficulty: Rlp::new(&block.vdf).val_at(3)?,
                transaction_hashes: block.transactions,
            })
        })
        .collect()
}
