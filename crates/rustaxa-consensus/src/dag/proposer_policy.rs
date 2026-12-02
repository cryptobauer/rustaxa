//! Defines proposer outcomes, backoff, waiting and stale-proof policy.

/// DAG proposer action: continue to the next local proposal stage.
pub const DAG_PROPOSER_ACTION_CONTINUE: u8 = 1;

/// DAG proposer action: skip this attempt and let the worker sleep.
pub const DAG_PROPOSER_ACTION_SKIP: u8 = 2;

/// DAG proposer action: retry later because an expected fact is not ready yet.
pub const DAG_PROPOSER_ACTION_RETRY_LATER: u8 = 3;

/// DAG proposer reason: all checks for the current stage passed.
pub const DAG_PROPOSER_REASON_OK: u32 = 0;

/// DAG proposer reason: no proposal-period mapping exists for the next DAG level.
pub const DAG_PROPOSER_REASON_MISSING_PROPOSAL_PERIOD: u32 = 1;

/// DAG proposer reason: the proposer has no VRF key in the DPoS snapshot.
pub const DAG_PROPOSER_REASON_MISSING_VRF_KEY: u32 = 2;

/// DAG proposer reason: wallet VRF public key does not match DPoS state.
pub const DAG_PROPOSER_REASON_VRF_KEY_MISMATCH: u32 = 3;

/// DAG proposer reason: DPoS state is unavailable for the proposal period.
pub const DAG_PROPOSER_REASON_DPOS_UNAVAILABLE: u32 = 4;

/// DAG proposer reason: proposer is not DPoS-eligible for the proposal period.
pub const DAG_PROPOSER_REASON_NOT_ELIGIBLE: u32 = 5;

/// DAG proposer reason: proposal vote denominator is zero.
pub const DAG_PROPOSER_REASON_ZERO_DENOMINATOR: u32 = 6;

/// DAG proposer reason: transaction pool is empty.
pub const DAG_PROPOSER_REASON_TRANSACTION_POOL_EMPTY: u32 = 7;

/// DAG proposer reason: non-finalized transaction count is above the proposal cap.
pub const DAG_PROPOSER_REASON_NON_FINALIZED_TRANSACTION_LIMIT: u32 = 8;

/// DAG proposer reason: FinalChain has not reached the proposal period yet.
pub const DAG_PROPOSER_REASON_FINALIZED_PERIOD_NOT_READY: u32 = 9;

/// DAG proposer reason: non-finalized DAG block count is above the hard pressure cap.
pub const DAG_PROPOSER_REASON_NON_FINALIZED_DAG_LIMIT: u32 = 10;

/// DAG proposer reason: low-difficulty non-finalized DAG pressure should delay the proposal.
pub const DAG_PROPOSER_REASON_LOW_DIFFICULTY_DAG_PRESSURE: u32 = 11;

/// DAG proposer reason: stale VDF difficulty should retry the same level later.
pub const DAG_PROPOSER_REASON_STALE_VDF_RETRY: u32 = 12;

/// DAG proposer reason: stale VDF difficulty started a new level retry window.
pub const DAG_PROPOSER_REASON_STALE_VDF_RESET: u32 = 13;

/// DAG proposer reason: live transaction packing selected no transactions.
pub const DAG_PROPOSER_REASON_PACKED_TRANSACTIONS_EMPTY: u32 = 14;

/// DAG proposer reason: the proposal period exists but its PBFT block hash is unavailable for VDF input.
pub const DAG_PROPOSER_REASON_MISSING_VDF_INPUT: u32 = 15;

/// DAG proposer reason: the transaction-pack executor was throttled by live network state.
pub const DAG_PROPOSER_REASON_TRANSACTION_PACK_THROTTLED: u32 = 16;

/// Rust-planned proposed DAG block was rejected by the add-block executor.
pub const DAG_PROPOSER_REASON_ADD_BLOCK_REJECTED: u32 = 17;

/// Rust-planned proposed DAG block was expired before the add-block executor accepted it.
pub const DAG_PROPOSER_REASON_ADD_BLOCK_EXPIRED: u32 = 18;

/// Rust-planned proposed DAG block referenced DAG blocks that were still unavailable at submission time.
pub const DAG_PROPOSER_REASON_ADD_BLOCK_MISSING_REFERENCES: u32 = 19;

/// DAG proposer worker is waiting while PBFT sync is active.
pub const DAG_PROPOSER_REASON_WORKER_PBFT_SYNCING: u32 = 20;

/// DAG proposer worker is waiting while the network packet queue is over limit.
pub const DAG_PROPOSER_REASON_WORKER_PACKET_QUEUE_OVER_LIMIT: u32 = 21;

/// DAG proposer worker is backing off after an attempt that did not propose a block.
pub const DAG_PROPOSER_REASON_WORKER_NO_BLOCK_PROPOSED: u32 = 22;

/// DAG proposer signing executor failed before add-block submission.
pub const DAG_PROPOSER_REASON_SIGNING_FAILED: u32 = 23;

/// DAG proposer observation changed while external facts were collected.
pub const DAG_PROPOSER_REASON_STALE_OBSERVATION: u32 = 24;

/// Rust-owned proposer VDF poll cadence executed by the compatibility shell.
pub const DAG_PROPOSER_VDF_POLL_INTERVAL_MS: u64 = 100;

/// Rust-owned stale-proof delay executed by the compatibility shell.
pub const DAG_PROPOSER_STALE_PROOF_SLEEP_MS: u64 = 1_000;

/// Rust-owned DAG proposer worker retry delay in milliseconds.
///
/// C++ worker threads execute the returned sleep mechanically, but retry-delay
/// policy belongs to the Rust scheduler planner.
pub const DAG_PROPOSER_WORKER_RETRY_DELAY_MS: u64 = 100;

/// Live facts for one DAG proposer worker-loop tick.
///
/// C++ supplies live network throttle facts and, after executing a proposal
/// attempt, the attempt result. Rust owns the command ordering and sleep
/// decision so the shim loop stays an executor for scheduling only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerWorkerCommandInput {
    pub pbft_syncing: bool,
    pub packet_queue_over_limit: bool,
    pub has_attempt_result: bool,
    pub attempt_returned_proposed: bool,
}

/// Rust-owned command for one DAG proposer worker-loop tick.
///
/// `attempt_proposal` asks the shell to execute one proposal attempt.
/// `sleep_after_tick` asks the shell scheduler to wait for `sleep_ms` before
/// the next tick. The reason code is telemetry only and does not affect command
/// execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerWorkerCommand {
    pub attempt_proposal: bool,
    pub sleep_after_tick: bool,
    pub sleep_ms: u64,
    pub reason_code: u32,
}

/// Input facts for the DAG proposer post-pack planner.
///
/// This stage runs after the live transaction manager boundary returns. Rust
/// owns the deterministic retry-state mutation for an empty packed result, but
/// it does not inspect transaction bodies, estimate gas, build VDF payloads, or
/// construct a `DagBlock`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerPostPackInput {
    pub proposal_level: u64,
    pub network_throttled: bool,
    pub packed_transaction_count: u64,
}

/// Rust-owned DAG proposer post-pack decision.
///
/// `action == DAG_PROPOSER_ACTION_CONTINUE` means C++ may continue to VDF proof
/// execution and block construction with the already-materialized transaction
/// list. Empty packed results return `SKIP` and carry the authoritative retry
/// state reset that legacy code performed locally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerPostPackPlan {
    pub action: u8,
    pub reason_code: u32,
    pub update_retry_state: bool,
    pub next_last_propose_level: u64,
    pub next_retry_count: u64,
}

/// Input for a DAG proposer retry-state reset after C++ finishes a live boundary.
///
/// This planner is used after Rust has already allowed proposal work to cross a
/// live compatibility boundary such as VDF proof execution, stale-proof sleep,
/// or local DAG insertion. It does not decide those side effects; it only owns
/// the deterministic retry cursor written when the proposer must stop retrying
/// the current local attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerRetryResetInput {
    pub proposal_level: u64,
}

/// Retry-state update emitted by Rust for post-boundary DAG proposer outcomes.
///
/// Callers must apply `next_last_propose_level` and `next_retry_count` together.
/// The current migration keeps those values in the C++ proposer sidecar, but the
/// values themselves are owned by the Rust proposer planner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerRetryResetPlan {
    pub update_retry_state: bool,
    pub next_last_propose_level: u64,
    pub next_retry_count: u64,
}

/// Input for checking whether an in-flight proposer VDF proof should be cancelled.
///
/// C++ still owns the async proof task and latest-frontier polling. Rust owns
/// the deterministic comparison that decides whether a newer proposal level
/// makes this proof obsolete for non-minimum difficulty work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerVdfWaitInput {
    pub proposal_level: u64,
    pub latest_proposal_level: u64,
    pub vdf_difficulty: u16,
    pub minimum_vdf_difficulty: u16,
}

/// Decision emitted while C++ waits for the proposer VDF proof task.
///
/// `cancel_in_flight_proof` means the C++ compatibility shell should request
/// cancellation and then apply the standard Rust-owned retry reset after the
/// proof task observes the token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerVdfWaitPlan {
    pub cancel_in_flight_proof: bool,
}

/// Input for checking a stale proposer VDF result after the compatibility sleep.
///
/// C++ still performs the sleep and latest-frontier read. Rust owns the
/// deterministic decision to skip the completed proof when a newer proposal
/// level appeared during that delay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerStaleProofInput {
    pub proposal_level: u64,
    pub latest_proposal_level: u64,
}

/// Decision emitted after a stale proposer VDF proof delay.
///
/// When `action == DAG_PROPOSER_ACTION_SKIP`, callers must apply the returned
/// retry cursor before exiting the proposal attempt. `CONTINUE` means the proof
/// is still usable by the compatibility block-construction path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerStaleProofPlan {
    pub action: u8,
    pub reason_code: u32,
    pub update_retry_state: bool,
    pub next_last_propose_level: u64,
    pub next_retry_count: u64,
}

/// Plans the deterministic DAG proposer action after live transaction packing.
///
/// C++ still owns the live transaction-pool read, materialization, and EVM gas
/// estimation boundary. Rust owns only the protocol decision for the observed
/// pack result and network throttle fact so retry state cannot silently diverge
/// from the Rust proposer runtime.
pub fn plan_dag_proposer_post_pack(input: DagProposerPostPackInput) -> DagProposerPostPackPlan {
    if input.network_throttled {
        return DagProposerPostPackPlan {
            action: DAG_PROPOSER_ACTION_RETRY_LATER,
            reason_code: DAG_PROPOSER_REASON_TRANSACTION_PACK_THROTTLED,
            update_retry_state: false,
            next_last_propose_level: input.proposal_level,
            next_retry_count: 0,
        };
    }

    if input.packed_transaction_count == 0 {
        let retry = plan_dag_proposer_retry_reset(DagProposerRetryResetInput {
            proposal_level: input.proposal_level,
        });
        return DagProposerPostPackPlan {
            action: DAG_PROPOSER_ACTION_SKIP,
            reason_code: DAG_PROPOSER_REASON_PACKED_TRANSACTIONS_EMPTY,
            update_retry_state: retry.update_retry_state,
            next_last_propose_level: retry.next_last_propose_level,
            next_retry_count: retry.next_retry_count,
        };
    }

    DagProposerPostPackPlan {
        action: DAG_PROPOSER_ACTION_CONTINUE,
        reason_code: DAG_PROPOSER_REASON_OK,
        update_retry_state: false,
        next_last_propose_level: input.proposal_level,
        next_retry_count: 0,
    }
}

/// Plans a retry-state reset after a live DAG proposer boundary completes.
///
/// The live boundary may be VDF cancellation, a stale-proof delay, or the local
/// `addDagBlock` attempt. Rust owns the resulting retry cursor so all proposer
/// exit paths converge on the same state transition.
pub fn plan_dag_proposer_retry_reset(
    input: DagProposerRetryResetInput,
) -> DagProposerRetryResetPlan {
    DagProposerRetryResetPlan {
        update_retry_state: true,
        next_last_propose_level: input.proposal_level,
        next_retry_count: 0,
    }
}

/// Plans one DAG proposer worker-loop command from live executor facts.
///
/// The worker thread, network object, and timer remain compatibility-shell
/// executors. This function owns the deterministic command order: wait for
/// network throttles, attempt once when allowed, then back off only when the
/// attempt did not propose a block.
pub fn plan_dag_proposer_worker_command(
    input: DagProposerWorkerCommandInput,
) -> DagProposerWorkerCommand {
    if input.pbft_syncing {
        return DagProposerWorkerCommand {
            attempt_proposal: false,
            sleep_after_tick: true,
            sleep_ms: DAG_PROPOSER_WORKER_RETRY_DELAY_MS,
            reason_code: DAG_PROPOSER_REASON_WORKER_PBFT_SYNCING,
        };
    }
    if input.packet_queue_over_limit {
        return DagProposerWorkerCommand {
            attempt_proposal: false,
            sleep_after_tick: true,
            sleep_ms: DAG_PROPOSER_WORKER_RETRY_DELAY_MS,
            reason_code: DAG_PROPOSER_REASON_WORKER_PACKET_QUEUE_OVER_LIMIT,
        };
    }
    if input.has_attempt_result {
        return DagProposerWorkerCommand {
            attempt_proposal: false,
            sleep_after_tick: !input.attempt_returned_proposed,
            sleep_ms: if input.attempt_returned_proposed {
                0
            } else {
                DAG_PROPOSER_WORKER_RETRY_DELAY_MS
            },
            reason_code: if input.attempt_returned_proposed {
                DAG_PROPOSER_REASON_OK
            } else {
                DAG_PROPOSER_REASON_WORKER_NO_BLOCK_PROPOSED
            },
        };
    }
    DagProposerWorkerCommand {
        attempt_proposal: true,
        sleep_after_tick: false,
        sleep_ms: 0,
        reason_code: DAG_PROPOSER_REASON_OK,
    }
}

/// Plans whether a DAG proposer should cancel an in-flight VDF proof.
///
/// This preserves the legacy rule: cancel only when the latest proposal level
/// has advanced by more than one and this attempt is not already at minimum
/// difficulty. The planner performs no polling and owns no cancellation token.
pub fn plan_dag_proposer_vdf_wait(input: DagProposerVdfWaitInput) -> DagProposerVdfWaitPlan {
    DagProposerVdfWaitPlan {
        cancel_in_flight_proof: input.latest_proposal_level
            > input.proposal_level.saturating_add(1)
            && input.vdf_difficulty > input.minimum_vdf_difficulty,
    }
}

/// Plans whether a stale proposer VDF proof should be skipped after sleeping.
///
/// The caller provides the latest proposal level after the compatibility
/// sleep. The bridge runtime derives that level from `DagManagerState`; this
/// planner owns the resulting action and retry cursor for the skip case.
pub fn plan_dag_proposer_stale_proof(
    input: DagProposerStaleProofInput,
) -> DagProposerStaleProofPlan {
    if input.latest_proposal_level > input.proposal_level {
        let retry = plan_dag_proposer_retry_reset(DagProposerRetryResetInput {
            proposal_level: input.proposal_level,
        });
        return DagProposerStaleProofPlan {
            action: DAG_PROPOSER_ACTION_SKIP,
            reason_code: DAG_PROPOSER_REASON_STALE_VDF_RETRY,
            update_retry_state: retry.update_retry_state,
            next_last_propose_level: retry.next_last_propose_level,
            next_retry_count: retry.next_retry_count,
        };
    }

    DagProposerStaleProofPlan {
        action: DAG_PROPOSER_ACTION_CONTINUE,
        reason_code: DAG_PROPOSER_REASON_OK,
        update_retry_state: false,
        next_last_propose_level: input.proposal_level,
        next_retry_count: 0,
    }
}
