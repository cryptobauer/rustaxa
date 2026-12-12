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

/// The service rejected the proposed DAG block.
pub const DAG_PROPOSER_REASON_ADD_BLOCK_REJECTED: u32 = 17;

/// The block expired before admission.
pub const DAG_PROPOSER_REASON_ADD_BLOCK_EXPIRED: u32 = 18;

/// Parent blocks were unavailable at submission.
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

/// Interval between checks of the frontier during proof generation.
pub const DAG_PROPOSER_VDF_POLL_INTERVAL_MS: u64 = 100;

/// Delay before the proposer checks a completed stale proof.
pub const DAG_PROPOSER_STALE_PROOF_SLEEP_MS: u64 = 1_000;

/// Delay before the worker retries a proposal.
pub const DAG_PROPOSER_WORKER_RETRY_DELAY_MS: u64 = 100;

/// Network conditions and optional result of the current attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerWorkerCommandInput {
    pub pbft_syncing: bool,
    pub packet_queue_over_limit: bool,
    pub has_attempt_result: bool,
    pub attempt_returned_proposed: bool,
}

/// The reason code is for telemetry. Use the action and delay fields to
/// schedule the next attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerWorkerCommand {
    pub attempt_proposal: bool,
    pub sleep_after_tick: bool,
    pub sleep_ms: u64,
    pub reason_code: u32,
}

/// Packing outcome for one proposal level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerPostPackInput {
    pub proposal_level: u64,
    pub network_throttled: bool,
    pub packed_transaction_count: u64,
}

/// An empty pack resets the retry state unless the network throttled packing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerPostPackPlan {
    pub action: u8,
    pub reason_code: u32,
    pub update_retry_state: bool,
    pub next_last_propose_level: u64,
    pub next_retry_count: u64,
}

/// Level to retain when the proposer resets the retry count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerRetryResetInput {
    pub proposal_level: u64,
}

/// Apply `next_last_propose_level` and `next_retry_count` together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerRetryResetPlan {
    pub update_retry_state: bool,
    pub next_last_propose_level: u64,
    pub next_retry_count: u64,
}

/// Frontier and difficulty observations during VDF computation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerVdfWaitInput {
    pub proposal_level: u64,
    pub latest_proposal_level: u64,
    pub vdf_difficulty: u16,
    pub minimum_vdf_difficulty: u16,
}

/// Cancellation request for the current proof task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerVdfWaitPlan {
    pub cancel_in_flight_proof: bool,
}

/// Proposal levels before and after the delay for a stale proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerStaleProofInput {
    pub proposal_level: u64,
    pub latest_proposal_level: u64,
}

/// Decision emitted after a stale proposer VDF proof delay.
///
/// When `action == DAG_PROPOSER_ACTION_SKIP`, callers must apply the returned
/// retry cursor before exiting the proposal attempt. `CONTINUE` means the proof
/// is still usable for block construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagProposerStaleProofPlan {
    pub action: u8,
    pub reason_code: u32,
    pub update_retry_state: bool,
    pub next_last_propose_level: u64,
    pub next_retry_count: u64,
}

/// Check throttling before treating an empty pack as a failed attempt.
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

/// Reset the retry count and retain the attempted level.
pub fn plan_dag_proposer_retry_reset(
    input: DagProposerRetryResetInput,
) -> DagProposerRetryResetPlan {
    DagProposerRetryResetPlan {
        update_retry_state: true,
        next_last_propose_level: input.proposal_level,
        next_retry_count: 0,
    }
}

/// Wait during PBFT sync or queue overload. Otherwise, attempt once and
/// delay the next attempt only if this one produced no block.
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

/// Check the frontier again after the delay. Any advance invalidates a
/// completed stale proof and resets the retry count.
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
