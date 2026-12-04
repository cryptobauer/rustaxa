//! Replays signed Go StateAPI transactions at their retained parent roots.
use super::dpos_replay::ReplayBlock;
use super::*;
use anyhow::{Context, bail};
use rustaxa_storage::ConcreteStateReader;
use rustaxa_types::{FinalChainRewardsConfig, GenesisDposConfig};
use serde_json::Value;
use std::path::PathBuf;

#[test]
#[ignore = "requires a generated Go DPoS fixture with retained state"]
fn imported_dpos_transactions_match_go_oracle() -> Result<()> {
    let path = PathBuf::from(std::env::var("RUSTAXA_DPOS_ORACLE")?);
    let manifest: Value = serde_json::from_slice(&std::fs::read(path.join("vectors.json"))?)?;
    let calls = manifest["calls"]
        .as_array()
        .context("missing oracle calls")?;
    let identity = |period: u64, root: &Value| -> Result<ConcreteStateIdentity> {
        Ok(ConcreteStateIdentity {
            period: period.into(),
            state_root: hex_bytes(root)?
                .try_into()
                .map_err(|_| anyhow::anyhow!("invalid state root width"))?,
        })
    };
    let mut roots = vec![identity(0, &manifest["genesis"])?];
    for (index, call) in calls.iter().enumerate() {
        let period = call["period"].as_u64().context("missing period")?;
        ensure!(period == index as u64 + 1, "oracle skipped a period");
        roots.push(identity(period, &call["root"])?);
    }
    let head = *roots.last().context("missing oracle head")?;
    let state_db = path.join("state_db");
    let reader = ConcreteStateReader::open_read_only(&state_db, head)?;
    let fork = &manifest["config"]["Hardforks"];
    let height = |value: &Value| value.as_u64().context("missing fork parameter");
    let rewards = FinalChainRewardsConfig {
        magnolia_period: height(&fork["MagnoliaHf"]["BlockNum"])?.into(),
        magnolia_jail_time: height(&fork["MagnoliaHf"]["JailTime"])?,
        cacti_period: height(&fork["CactiHf"]["BlockNum"])?.into(),
        cacti_jail_time: height(&fork["CactiHf"]["JailTime"])?,
        cacti_delegation_locking_period: height(&fork["CactiHf"]["DelegationLockingPeriod"])?,
        cornus_period: height(&fork["CornusHf"]["BlockNum"])?.into(),
        cornus_delegation_locking_period: height(&fork["CornusHf"]["DelegationLockingPeriod"])?,
        aspen_part_one_period: height(&fork["AspenHf"]["BlockNumPartOne"])?.into(),
        aspen_part_two_period: height(&fork["AspenHf"]["BlockNumPartTwo"])?.into(),
        fix_claim_all_block_num: height(&fork["FixClaimAllBlockNum"])?.into(),
        fix_redelegate_block_num: height(&fork["FixRedelegateBlockNum"])?.into(),
        phalaenopsis_period: height(&fork["PhalaenopsisHfBlockNum"])?.into(),
        ..Default::default()
    };
    let ficus = height(&fork["FicusHf"]["BlockNum"])?.into();
    let filters = std::env::var("RUSTAXA_DPOS_METHODS").unwrap_or_default();
    let mut failures = vec![];
    let mut checked = 0;
    for (index, call) in calls.iter().enumerate() {
        let method = call["method"].as_str().context("missing method")?;
        if !filters.is_empty() && !filters.split(',').any(|filter| method == filter) {
            continue;
        }
        let expected = roots[index + 1];
        let parent = roots[index];
        let dpos_bytes = reader
            .dpos_config_rlp_at(parent.period)?
            .context("missing DPoS configuration")?;
        let cfg = rlp::Rlp::new(&dpos_bytes);
        let amount = |idx| cfg.val_at::<ethereum_types::U256>(idx).map(Into::into);
        let dpos = GenesisDposConfig {
            eligibility_balance_threshold: amount(0)?,
            vote_eligibility_balance_step: amount(1)?,
            validator_maximum_stake: amount(2)?,
            minimum_deposit: amount(3)?,
            commission_change_delta: cfg.val_at(6)?,
            commission_change_frequency: cfg.val_at(7)?,
            delegation_delay: cfg.val_at(8)?,
            ..Default::default()
        };
        let delayed = roots[index.saturating_sub(usize::try_from(dpos.delegation_delay)?)];
        let fixture = ReplayBlock {
            parent,
            delayed,
            dpos,
            rewards: FinalChainRewardsConfig {
                dpos_delegation_locking_period: cfg.val_at(9)?,
                ..rewards.clone()
            },
            ficus,
        };
        let block = ExecutionBlockContext {
            period: expected.period,
            author: [0; 20],
            timestamp: 0,
            gas_limit: height(&call["gas"])?.into(),
            chain_id: 841,
            difficulty: Default::default(),
        };
        let phase = if expected.period >= rewards.cacti_period {
            InstructionPhase::Cacti
        } else if expected.period >= ficus {
            InstructionPhase::Ficus
        } else {
            InstructionPhase::Californicum
        };
        let profile = ExecutionProfile::for_phase(phase);
        let run = || -> Result<()> {
            let (actual, outputs) = fixture.replay(
                &state_db,
                head,
                &block,
                &[hex_bytes(&call["raw"])?],
                profile,
                expected.period >= rewards.cornus_period,
                false,
            )?;
            let [output] = outputs.as_slice() else {
                bail!("expected one execution result")
            };
            if method == "CALL registerValidator" {
                use rustaxa_evm::journal::JournalLifecycleEvent;
                let receipt = output
                    .lifecycle_receipt
                    .as_ref()
                    .context("missing lifecycle receipt")?;
                let changes: Vec<_> = receipt
                    .events()
                    .iter()
                    .filter_map(|event| match event {
                        JournalLifecycleEvent::NativeInputChanged {
                            source,
                            address,
                            previous,
                            value,
                            ..
                        } => Some((source, address, previous, value)),
                        _ => None,
                    })
                    .collect();
                let [(source, address, previous, value)] = changes.as_slice() else {
                    bail!("expected one retained VRF input change")
                };
                ensure!(
                    output.native.len() == 1
                        && output.native[0].invocation.id == **source
                        && address[19] == 0xfe
                        && previous != value
                        && **value == [0u8; 32],
                    "registration input differs from released caller memory"
                );
            }
            let tx = &output.transaction;
            ensure!(
                tx.sender.as_slice() == hex_bytes(&call["from"])?
                    && tx
                        .receiver
                        .as_ref()
                        .map(|a| a.as_slice())
                        .unwrap_or_default()
                        == hex_bytes(&call["to"])?,
                "transaction identity mismatch"
            );
            let TransactionExecutionResult::Executed(result) = &output.result else {
                bail!("unexpected consensus failure: {:?}", output.result)
            };
            let error = match &result.status {
                CodeExecutionStatus::Success => "",
                CodeExecutionStatus::Failure(CodeExecutionError::Native(error)) => {
                    error.error.as_str()
                }
                other => bail!("unexpected code execution status {other:?}"),
            };
            ensure!(
                error == call["error"].as_str().context("missing Go error")?,
                "expected error {}, got {error}",
                call["error"]
            );
            ensure!(
                result.gas_used.as_u64() == height(&call["gasUsed"])?,
                "gas {}, expected {}",
                result.gas_used.as_u64(),
                call["gasUsed"]
            );
            ensure!(
                result.output == hex_bytes(&call["result"])?,
                "ABI result {}, expected {}",
                hex::encode(&result.output),
                call["result"]
            );
            let logs = call["logs"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            ensure!(
                result.logs.len() == logs.len(),
                "log count {} != {}",
                result.logs.len(),
                logs.len()
            );
            for (actual, log) in result.logs.iter().zip(logs) {
                ensure!(
                    actual.address.as_slice() == hex_bytes(&log["address"])?
                        && actual.data == hex_bytes(&log["data"])?,
                    "log address or data mismatch"
                );
                let topics = log["topics"].as_array().context("missing log topics")?;
                ensure!(actual.topics.len() == topics.len(), "topic count mismatch");
                for (topic, want) in actual.topics.iter().zip(topics) {
                    ensure!(topic.as_slice() == hex_bytes(want)?, "log topic mismatch");
                }
            }
            ensure!(
                actual == expected,
                "computed root {}, expected {}",
                hex::encode(actual.state_root),
                hex::encode(expected.state_root)
            );
            Ok(())
        };
        match run() {
            Ok(()) => eprintln!("period {} {method} matched", expected.period.as_u64()),
            Err(e) => {
                eprintln!("period {} {method}: {e:#}", expected.period.as_u64());
                failures.push(format!("{method} at {}: {e:#}", expected.period.as_u64()));
            }
        }
        checked += 1;
    }
    ensure!(checked > 0, "no method matched filter {filters}");
    ensure!(
        failures.is_empty(),
        "{} fixture divergences:\n{}",
        failures.len(),
        failures.join("\n")
    );
    Ok(())
}

fn hex_bytes(value: &Value) -> Result<Vec<u8>> {
    Ok(hex::decode(
        value
            .as_str()
            .context("missing hex bytes")?
            .strip_prefix("0x")
            .context("missing hex prefix")?,
    )?)
}
