//! Calculates the wait until the next manager step.

use super::*;

/// The deadline and elapsed time are relative to the start of the same round.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PbftManagerSleepFact {
    /// Next-step deadline in milliseconds from the current round start.
    pub next_step_time_ms: i64,
    /// Elapsed milliseconds in the current PBFT round.
    pub round_elapsed_ms: i64,
    /// Current PBFT step.
    pub step: u64,
}

/// Use `sleep_ms` only for an accepted plan with `should_sleep` set.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerSleepPlan {
    /// Whether the fact bundle was accepted.
    pub accepted: bool,
    /// Whether to wait before starting the next tick.
    pub should_sleep: bool,
    /// Wait duration in milliseconds when `should_sleep` is true.
    pub sleep_ms: u64,
    /// Current PBFT step from the accepted fact bundle.
    pub step: u64,
    /// Stable error detail for rejected facts.
    pub error_code: String,
}

/// A passed deadline needs no wait. Negative elapsed time increases the wait. The
/// subtraction saturates at the signed integer limits.
pub fn plan_pbft_manager_sleep_until_next_step(fact: PbftManagerSleepFact) -> PbftManagerSleepPlan {
    let remaining_ms = fact.next_step_time_ms.saturating_sub(fact.round_elapsed_ms);
    if remaining_ms <= 0 {
        return PbftManagerSleepPlan {
            accepted: true,
            should_sleep: false,
            sleep_ms: 0,
            step: fact.step,
            error_code: String::new(),
        };
    }

    match u64::try_from(remaining_ms) {
        Ok(sleep_ms) => PbftManagerSleepPlan {
            accepted: true,
            should_sleep: true,
            sleep_ms,
            step: fact.step,
            error_code: String::new(),
        },
        Err(_) => PbftManagerSleepPlan {
            accepted: false,
            should_sleep: false,
            sleep_ms: 0,
            step: fact.step,
            error_code: "PBFT_MANAGER_SLEEP_DURATION_OVERFLOW".to_string(),
        },
    }
}

/// Rejects a snapshot that is not ready or whose deadline exceeds the signed millisecond
/// range.
pub fn plan_pbft_manager_runtime_sleep_until_next_step(
    snapshot: &PbftManagerRuntimeSnapshot,
    round_elapsed_ms: i64,
) -> PbftManagerSleepPlan {
    if snapshot.status != PbftManagerStartupRestoreStatus::Ready {
        return PbftManagerSleepPlan {
            accepted: false,
            should_sleep: false,
            sleep_ms: 0,
            step: snapshot.step,
            error_code: if snapshot.error_code.is_empty() {
                "PBFT_MANAGER_SLEEP_RUNTIME_SNAPSHOT_NOT_READY".to_string()
            } else {
                snapshot.error_code.clone()
            },
        };
    }

    let Ok(next_step_time_ms) = i64::try_from(snapshot.next_step_time_ms) else {
        return PbftManagerSleepPlan {
            accepted: false,
            should_sleep: false,
            sleep_ms: 0,
            step: snapshot.step,
            error_code: "PBFT_MANAGER_SLEEP_DEADLINE_OVERFLOW".to_string(),
        };
    };

    plan_pbft_manager_sleep_until_next_step(PbftManagerSleepFact {
        next_step_time_ms,
        round_elapsed_ms,
        step: snapshot.step,
    })
}
