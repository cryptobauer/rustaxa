//! Protects the durable inputs that the production application needs at restart.

use super::BoundConsensusApplication;
use crate::dag::DagManagerState;
use crate::pbft_chain::PbftChainHead;
use crate::pbft_manager::{
    PbftManagerStartupReplayRangeFact, plan_pbft_manager_startup_replay_ranges,
};
use anyhow::{Context, Result, ensure};
use rustaxa_storage::{LightHistoryPruneReport, LightHistoryPruneRequest, Storage};
use rustaxa_types::PillarBlock;

impl BoundConsensusApplication {
    /// Prunes an older history prefix while preserving the restart inputs.
    ///
    /// Period and DAG-level cutoffs apply together. A request that overlaps
    /// required history leaves both ranges intact and returns its original
    /// cutoffs with `changed = false`. Storage and invalid head errors propagate.
    #[doc(hidden)]
    pub fn prune_light_history(
        &self,
        request: LightHistoryPruneRequest,
    ) -> Result<LightHistoryPruneReport> {
        let _action = self.source.mutation()?;
        let head = self.core.pbft.pbft_chain_head();
        let Some(replay_floor) = replay_retention_floor(PbftManagerStartupReplayRangeFact {
            final_chain_last_block: self.core.final_chain.last_block_number()?,
            pbft_chain_size: head.size,
            delegation_delay: self.core.final_chain.dpos_delegation_delay(),
            recently_finalized_factor: self
                .core
                .pbft
                .process_synced_policy()
                .recently_finalized_factor,
        })?
        else {
            return Ok(skipped_prune(request));
        };
        if request.end_period_exclusive > replay_floor {
            return Ok(skipped_prune(request));
        }

        if request.end_period_exclusive > dag_anchor_recovery_floor(&self.core.storage, head)? {
            return Ok(skipped_prune(request));
        }

        if request.first_retained_dag_level != 0 {
            let dag = self.core.dag_transaction.lock_dag()?;
            if request.first_retained_dag_level > dag_level_retention_floor(&dag.state)? {
                return Ok(skipped_prune(request));
            }
        }

        let sortition_floor = self
            .core
            .dag_transaction
            .lock_sortition()?
            .restart_replay_floor(head.size)?;
        if sortition_floor.is_some_and(|floor| request.end_period_exclusive > floor) {
            return Ok(skipped_prune(request));
        }

        let pillar_rlp = self.core.pbft.latest_finalized_pillar_block_rlp()?;
        if !pillar_rlp.is_empty() {
            let pillar = PillarBlock::decode_rlp(&pillar_rlp)?;
            ensure!(
                self.core.storage.pillar().rlp(pillar.period)?.as_deref()
                    == Some(pillar_rlp.as_slice()),
                "PRODUCTION_LIGHT_HISTORY_PILLAR_PREDECESSOR_MISMATCH"
            );
            if request.end_period_exclusive > pillar.period {
                return Ok(skipped_prune(request));
            }
        }

        self.core.prune_light_history(request)
    }
}

fn replay_retention_floor(fact: PbftManagerStartupReplayRangeFact) -> Result<Option<u64>> {
    let ranges = plan_pbft_manager_startup_replay_ranges(fact);
    ensure!(ranges.accepted, "{}", ranges.error_code);
    // FinalChain replay can depend on lambda values from earlier periods.
    // Wait for paired publication before pruning any history.
    Ok(
        (ranges.recent_to_period != 0 && !ranges.has_finalization_range)
            .then_some(ranges.recent_from_period),
    )
}

fn skipped_prune(request: LightHistoryPruneRequest) -> LightHistoryPruneReport {
    LightHistoryPruneReport {
        changed: false,
        end_period_exclusive: request.end_period_exclusive,
        first_retained_dag_level: request.first_retained_dag_level,
        rebuilt_secondary_indexes: false,
    }
}

fn dag_anchor_recovery_floor(storage: &Storage, head: PbftChainHead) -> Result<u64> {
    let anchor_hash = head.last_non_null_pbft_dag_anchor_hash;
    if anchor_hash.is_zero() {
        // PBFT restore follows previous block links to period 1 when all pivots are null.
        return Ok(1);
    }
    let (period, _) = storage.dag().period(anchor_hash)?;
    ensure!(
        period > 0 && period <= head.size,
        "PRODUCTION_LIGHT_HISTORY_DAG_ANCHOR_PERIOD_INVALID"
    );
    Ok(period)
}

fn dag_level_retention_floor(dag: &DagManagerState) -> Result<u64> {
    let anchor = *dag
        .block_levels()
        .get(&dag.anchor())
        .context("PRODUCTION_LIGHT_HISTORY_DAG_ANCHOR_LEVEL_MISSING")?;
    let first_active = dag
        .non_finalized_blocks()
        .first_key_value()
        .map(|(&level, _)| level);
    Ok(dag
        .dag_expiry_level()
        .min(anchor)
        .min(first_active.unwrap_or(u64::MAX)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dag::{DagManagerBlock, DagManagerSnapshot};
    use ethereum_types::H256;
    use rustaxa_storage::Config;

    #[test]
    fn positive_delay_retains_the_complete_recent_period_window() {
        let fact = PbftManagerStartupReplayRangeFact {
            final_chain_last_block: 4,
            pbft_chain_size: 4,
            delegation_delay: 1,
            recently_finalized_factor: 2,
        };
        assert_eq!(replay_retention_floor(fact).unwrap(), Some(2));
        assert_eq!(
            replay_retention_floor(PbftManagerStartupReplayRangeFact {
                final_chain_last_block: 2,
                pbft_chain_size: 2,
                ..fact
            })
            .unwrap(),
            Some(1)
        );
    }

    #[test]
    fn skips_pruning_until_final_chain_catches_up_and_rejects_an_inverted_head() {
        let fact = PbftManagerStartupReplayRangeFact {
            final_chain_last_block: 2,
            pbft_chain_size: 3,
            delegation_delay: 1,
            recently_finalized_factor: 2,
        };
        assert_eq!(replay_retention_floor(fact).unwrap(), None);
        let error = replay_retention_floor(PbftManagerStartupReplayRangeFact {
            final_chain_last_block: 4,
            ..fact
        })
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "PBFT_MANAGER_STARTUP_REPLAY_FINAL_CHAIN_AHEAD"
        );
    }

    #[test]
    fn dag_anchor_recovery_keeps_null_pivot_history_or_the_indexed_anchor() -> Result<()> {
        let path = crate::test_paths::new_path("light_history_dag_anchor");
        let storage = Storage::new(Config::new(path.clone()))?;
        let mut head = PbftChainHead {
            head_hash: H256::zero(),
            size: 4,
            non_empty_size: 0,
            last_pbft_block_hash: H256::repeat_byte(4),
            last_non_null_pbft_dag_anchor_hash: H256::zero(),
        };
        assert_eq!(dag_anchor_recovery_floor(&storage, head)?, 1);

        let anchor = H256::repeat_byte(2);
        head.last_non_null_pbft_dag_anchor_hash = anchor;
        head.non_empty_size = 1;
        assert!(dag_anchor_recovery_floor(&storage, head).is_err());
        storage.dag().write_period(anchor, 2, 0)?;
        assert_eq!(dag_anchor_recovery_floor(&storage, head)?, 2);
        drop(storage);
        std::fs::remove_dir_all(path)?;
        Ok(())
    }

    #[test]
    fn dag_level_retention_keeps_live_levels_below_expiry() -> Result<()> {
        let genesis = H256::repeat_byte(1);
        let anchor = H256::repeat_byte(2);
        let mut dag = DagManagerState::new(genesis, 10)?;
        assert_eq!(dag_level_retention_floor(&dag)?, 0);
        let mut snapshot = DagManagerSnapshot {
            old_anchor: genesis,
            anchor,
            anchor_level: 15,
            period: 4,
            max_level: 30,
            dag_expiry_level: 20,
            non_finalized_min_difficulty: u32::MAX,
            non_finalized_blocks: Vec::new(),
        };
        dag.rebuild_from_snapshot(snapshot.clone())?;
        assert_eq!(dag_level_retention_floor(&dag)?, 15);
        snapshot.anchor_level = 25;
        snapshot.non_finalized_blocks.push(DagManagerBlock {
            hash: H256::repeat_byte(3),
            pivot: genesis,
            tips: Vec::new(),
            level: 18,
            difficulty: 1,
        });
        dag.rebuild_from_snapshot(snapshot)?;
        assert_eq!(dag_level_retention_floor(&dag)?, 18);
        Ok(())
    }
}
