//! Synthetic-fixture diagnostics for independent reward replay mismatches.

use super::*;

#[cfg(feature = "synthetic-fixtures")]
pub(super) fn reward_mismatch_diagnostic(
    before: (&DposSnapshot, &DposSnapshot),
    after: (&DposSnapshot, &DposSnapshot),
    equality: (bool, bool),
    rewards: (&DposTokenAmount, &DposTokenAmount),
    scheduler: (
        &Option<FinalChainPreparedRewardSchedulerSuccessor>,
        &reward_scheduler::FinalChainRewardSchedulerCleanupPlan,
    ),
    distribution_input: &impl std::fmt::Debug,
    fee_input: &impl std::fmt::Debug,
) {
    let (replay_before, independent_before) = before;
    let (replay_after, independent_after) = after;
    let (reward_equal, scheduler_equal) = equality;
    let (replay_reward, independent_reward) = rewards;
    let (replay_scheduler, independent_cleanup) = scheduler;
    struct Limited {
        text: String,
        truncated: bool,
    }
    impl std::fmt::Write for Limited {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            for c in s.chars() {
                if self.text.len() + c.len_utf8() > 256 {
                    self.truncated = true;
                    break;
                }
                self.text.push(c);
            }
            Ok(())
        }
    }
    fn bounded(value: &impl std::fmt::Debug) -> (String, bool) {
        use std::fmt::Write;
        let mut out = Limited {
            text: String::new(),
            truncated: false,
        };
        let _ = write!(&mut out, "{value:?}");
        (out.text, out.truncated)
    }
    eprintln!(
        "REWARD_MISMATCH_DIAGNOSTIC period=5 snapshot_equal={} reward_equal={} scheduler_equal={} replay_reward={:?} independent_reward={:?} replay_scheduler={:?} cleanup={:?}",
        replay_after == independent_after,
        reward_equal,
        scheduler_equal,
        bounded(replay_reward),
        bounded(independent_reward),
        bounded(replay_scheduler),
        bounded(independent_cleanup)
    );
    eprintln!(
        "REWARD_MISMATCH_INPUT distribution={:?} fees={:?}",
        bounded(distribution_input),
        bounded(fee_input)
    );
    let mut unequal = 0usize;
    macro_rules! field {
        ($name:ident) => {
            if replay_after.$name != independent_after.$name {
                unequal += 1;
                eprintln!("REWARD_MISMATCH_FIELD name={} replay_before={:?} independent_before={:?} replay_after={:?} independent_after={:?}",
                    stringify!($name), bounded(&replay_before.$name), bounded(&independent_before.$name),
                    bounded(&replay_after.$name), bounded(&independent_after.$name));
            }
        };
    }
    field!(total_stakes);
    field!(commission_rewards);
    field!(delegator_rewards);
    field!(validator_metadata);
    field!(vrf_keys);
    field!(vote_counts);
    field!(total_vote_count);
    field!(delegations);
    field!(validator_order);
    field!(delegator_validators);
    field!(delegation_ledger_history_complete);
    field!(delegation_reward_cursors);
    field!(validator_reward_per_stake);
    field!(aspen_supply_state);
    field!(undelegations_v2);
    field!(undelegations);
    field!(retained_undelegation_counts);
    field!(validator_row_authority);
    field!(undelegation_v2_last_ids);
    field!(slashing_jail_blocks);
    field!(slashing_jailed_validators);
    field!(slashing_double_voting_proofs);
    field!(reward_reference_graph);
    field!(redelegate_same_validator_history_complete);
    field!(redelegate_same_validator_corruption);
    eprintln!(
        "REWARD_MISMATCH_FIELDS_COMPLETE checked=25 unequal={unequal} values_truncation_reported=true"
    );
}
