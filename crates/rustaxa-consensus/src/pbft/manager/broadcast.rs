//! Selects vote broadcasts and applies the counter reports.

/// Broadcast action family selected by Rust for one `broadcastVotes()` tick.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerBroadcastAction {
    /// No broadcast threshold has been reached.
    Noop,
    /// Broadcast reward, own PBFT, and own pillar votes.
    PeriodVotes,
    /// Broadcast period votes plus current/previous round 2t+1 bundles.
    RoundVotes,
    /// Unknown bridge action.
    Unknown,
}

impl PbftManagerBroadcastAction {
    /// Stable bridge code for the broadcast action.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Noop => 0,
            Self::PeriodVotes => 1,
            Self::RoundVotes => 2,
            Self::Unknown => 254,
        }
    }

    /// Decodes a stable bridge action code.
    pub const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Noop,
            1 => Self::PeriodVotes,
            2 => Self::RoundVotes,
            _ => Self::Unknown,
        }
    }
}

/// Broadcast plan status selected by Rust.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerBroadcastStatus {
    /// The plan is valid and ready for optional C++ execution.
    Ready,
    /// Supplied facts violate the broadcast planner contract.
    InvalidFact,
    /// C++ reported an executor failure.
    ExecutorFailed,
    /// C++ reported an unknown or mismatched action.
    InvalidReport,
}

impl PbftManagerBroadcastStatus {
    /// Stable bridge code for the broadcast status.
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Ready => 0,
            Self::InvalidFact => 1,
            Self::ExecutorFailed => 2,
            Self::InvalidReport => 3,
        }
    }
}

/// Compact timing/counter facts for Rust-owned PBFT vote broadcast planning.
///
/// Inputs:
/// - elapsed times and lambda are supplied as milliseconds.
/// - counters are the current C++ compatibility mirrors.
/// - thresholds are passed from the manager constants so tests and future
///   configuration can validate the same planner without hardcoding globals.
///
/// Outputs are produced by `plan_pbft_manager_broadcast`.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerBroadcastFact {
    /// Elapsed time since the current round started.
    pub round_elapsed_ms: u64,
    /// Elapsed time since the current period started.
    pub period_elapsed_ms: u64,
    /// Current round lambda in milliseconds.
    pub current_round_lambda_ms: u64,
    /// Broadcast threshold multiplier.
    pub broadcast_lambda_threshold: u32,
    /// Rebroadcast threshold multiplier.
    pub rebroadcast_lambda_threshold: u32,
    /// Counter for normal round broadcasts.
    pub broadcast_votes_counter: u32,
    /// Counter for round rebroadcasts.
    pub rebroadcast_votes_counter: u32,
    /// Counter for normal period/reward broadcasts.
    pub broadcast_reward_votes_counter: u32,
    /// Counter for period/reward rebroadcasts.
    pub rebroadcast_reward_votes_counter: u32,
}

/// Rust-owned broadcast plan for one `broadcastVotes()` call.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerBroadcastPlan {
    /// Plan status.
    pub status: PbftManagerBroadcastStatus,
    /// Vote family C++ should broadcast.
    pub action: PbftManagerBroadcastAction,
    /// Whether C++ should use rebroadcast network send semantics.
    pub rebroadcast: bool,
    /// Counter value to apply after Rust accepts a successful executor report.
    pub next_broadcast_votes_counter: u32,
    /// Counter value to apply after Rust accepts a successful executor report.
    pub next_rebroadcast_votes_counter: u32,
    /// Counter value to apply after Rust accepts a successful executor report.
    pub next_broadcast_reward_votes_counter: u32,
    /// Counter value to apply after Rust accepts a successful executor report.
    pub next_rebroadcast_reward_votes_counter: u32,
    /// Stable diagnostic code for bridge/log consumers.
    pub error_code: String,
}

/// C++ executor report for one Rust-planned vote broadcast.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerBroadcastReport {
    /// Action C++ attempted to execute.
    pub action: PbftManagerBroadcastAction,
    /// Whether C++ used rebroadcast network send semantics.
    pub rebroadcast: bool,
    /// Whether the network executor completed the requested action.
    pub success: bool,
    /// Optional executor diagnostic.
    pub error_code: String,
}

/// Result of a Rust-accepted or rejected broadcast executor report.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerBroadcastReportResult {
    /// Report validation status.
    pub status: PbftManagerBroadcastStatus,
    /// True when C++ may apply the returned counter mirrors.
    pub apply_counters: bool,
    /// Counter value to apply when `apply_counters` is true.
    pub broadcast_votes_counter: u32,
    /// Counter value to apply when `apply_counters` is true.
    pub rebroadcast_votes_counter: u32,
    /// Counter value to apply when `apply_counters` is true.
    pub broadcast_reward_votes_counter: u32,
    /// Counter value to apply when `apply_counters` is true.
    pub rebroadcast_reward_votes_counter: u32,
    /// Stable diagnostic code for bridge/log consumers.
    pub error_code: String,
}

fn pbft_manager_broadcast_invalid(
    fact: PbftManagerBroadcastFact,
    error_code: impl Into<String>,
) -> PbftManagerBroadcastPlan {
    PbftManagerBroadcastPlan {
        status: PbftManagerBroadcastStatus::InvalidFact,
        action: PbftManagerBroadcastAction::Noop,
        rebroadcast: false,
        next_broadcast_votes_counter: fact.broadcast_votes_counter,
        next_rebroadcast_votes_counter: fact.rebroadcast_votes_counter,
        next_broadcast_reward_votes_counter: fact.broadcast_reward_votes_counter,
        next_rebroadcast_reward_votes_counter: fact.rebroadcast_reward_votes_counter,
        error_code: error_code.into(),
    }
}

fn pbft_manager_broadcast_ready(
    action: PbftManagerBroadcastAction,
    rebroadcast: bool,
    next_broadcast_votes_counter: u32,
    next_rebroadcast_votes_counter: u32,
    next_broadcast_reward_votes_counter: u32,
    next_rebroadcast_reward_votes_counter: u32,
) -> PbftManagerBroadcastPlan {
    PbftManagerBroadcastPlan {
        status: PbftManagerBroadcastStatus::Ready,
        action,
        rebroadcast,
        next_broadcast_votes_counter,
        next_rebroadcast_votes_counter,
        next_broadcast_reward_votes_counter,
        next_rebroadcast_reward_votes_counter,
        error_code: if action == PbftManagerBroadcastAction::Noop {
            "PBFT_MANAGER_BROADCAST_NOOP".to_string()
        } else {
            String::new()
        },
    }
}

fn ratio_threshold_exceeded(elapsed_ms: u64, lambda_ms: u64, threshold: u32, counter: u32) -> bool {
    elapsed_ms / lambda_ms > u64::from(threshold).saturating_mul(u64::from(counter))
}

fn pbft_manager_counter_increment(value: u32) -> Option<u32> {
    value.checked_add(1)
}

/// Plans one Rust-owned PBFT vote broadcast decision.
///
/// Rust owns the threshold comparisons, branch priority, rebroadcast flag, and
/// post-success counter values. C++ remains the executor for resolving retained
/// vote payloads/sidecars and calling network gossip APIs.
#[must_use]
pub fn plan_pbft_manager_broadcast(fact: PbftManagerBroadcastFact) -> PbftManagerBroadcastPlan {
    if fact.current_round_lambda_ms == 0 {
        return pbft_manager_broadcast_invalid(fact, "PBFT_MANAGER_BROADCAST_ZERO_LAMBDA");
    }
    if fact.broadcast_lambda_threshold == 0 || fact.rebroadcast_lambda_threshold == 0 {
        return pbft_manager_broadcast_invalid(fact, "PBFT_MANAGER_BROADCAST_ZERO_THRESHOLD");
    }
    if fact.broadcast_votes_counter == 0
        || fact.rebroadcast_votes_counter == 0
        || fact.broadcast_reward_votes_counter == 0
        || fact.rebroadcast_reward_votes_counter == 0
    {
        return pbft_manager_broadcast_invalid(fact, "PBFT_MANAGER_BROADCAST_ZERO_COUNTER");
    }

    if ratio_threshold_exceeded(
        fact.round_elapsed_ms,
        fact.current_round_lambda_ms,
        fact.rebroadcast_lambda_threshold,
        fact.rebroadcast_votes_counter,
    ) {
        let Some(next_broadcast_votes_counter) =
            pbft_manager_counter_increment(fact.broadcast_votes_counter)
        else {
            return pbft_manager_broadcast_invalid(fact, "PBFT_MANAGER_BROADCAST_COUNTER_OVERFLOW");
        };
        let Some(next_rebroadcast_votes_counter) =
            pbft_manager_counter_increment(fact.rebroadcast_votes_counter)
        else {
            return pbft_manager_broadcast_invalid(fact, "PBFT_MANAGER_BROADCAST_COUNTER_OVERFLOW");
        };
        return pbft_manager_broadcast_ready(
            PbftManagerBroadcastAction::RoundVotes,
            true,
            next_broadcast_votes_counter,
            next_rebroadcast_votes_counter,
            fact.broadcast_reward_votes_counter,
            fact.rebroadcast_reward_votes_counter,
        );
    }

    if ratio_threshold_exceeded(
        fact.round_elapsed_ms,
        fact.current_round_lambda_ms,
        fact.broadcast_lambda_threshold,
        fact.broadcast_votes_counter,
    ) {
        let Some(next_broadcast_votes_counter) =
            pbft_manager_counter_increment(fact.broadcast_votes_counter)
        else {
            return pbft_manager_broadcast_invalid(fact, "PBFT_MANAGER_BROADCAST_COUNTER_OVERFLOW");
        };
        return pbft_manager_broadcast_ready(
            PbftManagerBroadcastAction::RoundVotes,
            false,
            next_broadcast_votes_counter,
            fact.rebroadcast_votes_counter,
            fact.broadcast_reward_votes_counter,
            fact.rebroadcast_reward_votes_counter,
        );
    }

    if ratio_threshold_exceeded(
        fact.period_elapsed_ms,
        fact.current_round_lambda_ms,
        fact.rebroadcast_lambda_threshold,
        fact.rebroadcast_reward_votes_counter,
    ) {
        let Some(next_broadcast_reward_votes_counter) =
            pbft_manager_counter_increment(fact.broadcast_reward_votes_counter)
        else {
            return pbft_manager_broadcast_invalid(fact, "PBFT_MANAGER_BROADCAST_COUNTER_OVERFLOW");
        };
        let Some(next_rebroadcast_reward_votes_counter) =
            pbft_manager_counter_increment(fact.rebroadcast_reward_votes_counter)
        else {
            return pbft_manager_broadcast_invalid(fact, "PBFT_MANAGER_BROADCAST_COUNTER_OVERFLOW");
        };
        return pbft_manager_broadcast_ready(
            PbftManagerBroadcastAction::PeriodVotes,
            true,
            fact.broadcast_votes_counter,
            fact.rebroadcast_votes_counter,
            next_broadcast_reward_votes_counter,
            next_rebroadcast_reward_votes_counter,
        );
    }

    if ratio_threshold_exceeded(
        fact.period_elapsed_ms,
        fact.current_round_lambda_ms,
        fact.broadcast_lambda_threshold,
        fact.broadcast_reward_votes_counter,
    ) {
        let Some(next_broadcast_reward_votes_counter) =
            pbft_manager_counter_increment(fact.broadcast_reward_votes_counter)
        else {
            return pbft_manager_broadcast_invalid(fact, "PBFT_MANAGER_BROADCAST_COUNTER_OVERFLOW");
        };
        return pbft_manager_broadcast_ready(
            PbftManagerBroadcastAction::PeriodVotes,
            false,
            fact.broadcast_votes_counter,
            fact.rebroadcast_votes_counter,
            next_broadcast_reward_votes_counter,
            fact.rebroadcast_reward_votes_counter,
        );
    }

    pbft_manager_broadcast_ready(
        PbftManagerBroadcastAction::Noop,
        false,
        fact.broadcast_votes_counter,
        fact.rebroadcast_votes_counter,
        fact.broadcast_reward_votes_counter,
        fact.rebroadcast_reward_votes_counter,
    )
}

/// Validates a C++ executor report before counter mirrors are updated.
#[must_use]
pub fn report_pbft_manager_broadcast(
    plan: PbftManagerBroadcastPlan,
    report: PbftManagerBroadcastReport,
) -> PbftManagerBroadcastReportResult {
    if plan.status != PbftManagerBroadcastStatus::Ready {
        return PbftManagerBroadcastReportResult {
            status: plan.status,
            apply_counters: false,
            broadcast_votes_counter: plan.next_broadcast_votes_counter,
            rebroadcast_votes_counter: plan.next_rebroadcast_votes_counter,
            broadcast_reward_votes_counter: plan.next_broadcast_reward_votes_counter,
            rebroadcast_reward_votes_counter: plan.next_rebroadcast_reward_votes_counter,
            error_code: plan.error_code,
        };
    }

    if report.action == PbftManagerBroadcastAction::Unknown
        || report.action != plan.action
        || report.rebroadcast != plan.rebroadcast
    {
        return PbftManagerBroadcastReportResult {
            status: PbftManagerBroadcastStatus::InvalidReport,
            apply_counters: false,
            broadcast_votes_counter: plan.next_broadcast_votes_counter,
            rebroadcast_votes_counter: plan.next_rebroadcast_votes_counter,
            broadcast_reward_votes_counter: plan.next_broadcast_reward_votes_counter,
            rebroadcast_reward_votes_counter: plan.next_rebroadcast_reward_votes_counter,
            error_code: "PBFT_MANAGER_BROADCAST_REPORT_ACTION_MISMATCH".to_string(),
        };
    }

    if !report.success {
        return PbftManagerBroadcastReportResult {
            status: PbftManagerBroadcastStatus::ExecutorFailed,
            apply_counters: false,
            broadcast_votes_counter: plan.next_broadcast_votes_counter,
            rebroadcast_votes_counter: plan.next_rebroadcast_votes_counter,
            broadcast_reward_votes_counter: plan.next_broadcast_reward_votes_counter,
            rebroadcast_reward_votes_counter: plan.next_rebroadcast_reward_votes_counter,
            error_code: if report.error_code.is_empty() {
                "PBFT_MANAGER_BROADCAST_EXECUTOR_FAILED".to_string()
            } else {
                report.error_code
            },
        };
    }

    PbftManagerBroadcastReportResult {
        status: PbftManagerBroadcastStatus::Ready,
        apply_counters: plan.action != PbftManagerBroadcastAction::Noop,
        broadcast_votes_counter: plan.next_broadcast_votes_counter,
        rebroadcast_votes_counter: plan.next_rebroadcast_votes_counter,
        broadcast_reward_votes_counter: plan.next_broadcast_reward_votes_counter,
        rebroadcast_reward_votes_counter: plan.next_rebroadcast_reward_votes_counter,
        error_code: String::new(),
    }
}
