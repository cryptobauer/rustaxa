//! Plans the actions for each PBFT round state.

use super::*;

fn ready_state_action_plan(
    primary_intent: PbftManagerStateActionIntent,
    primary_hash: [u8; 32],
    secondary_intent: PbftManagerStateActionIntent,
    secondary_hash: [u8; 32],
    go_finish_state: bool,
    loop_back_finish_state: bool,
) -> PbftManagerStateActionPlan {
    PbftManagerStateActionPlan {
        status: PbftManagerStateActionStatus::Ready,
        primary_intent,
        primary_hash,
        secondary_intent,
        secondary_hash,
        go_finish_state,
        loop_back_finish_state,
        error_code: String::new(),
    }
}

fn reject_state_action_plan(
    status: PbftManagerStateActionStatus,
    error_code: &str,
) -> PbftManagerStateActionPlan {
    PbftManagerStateActionPlan {
        status,
        primary_intent: PbftManagerStateActionIntent::Noop,
        primary_hash: [0; 32],
        secondary_intent: PbftManagerStateActionIntent::Noop,
        secondary_hash: [0; 32],
        go_finish_state: false,
        loop_back_finish_state: false,
        error_code: error_code.to_string(),
    }
}

/// Plans one PBFT manager state action from explicit protocol facts.
///
/// The plan is side-effect-free. It deliberately does not validate or
/// materialize PBFT blocks, generate votes, write storage, sleep, gossip, or
/// execute FinalChain/EVM logic. Those remain executor responsibilities around
/// the Rust-owned protocol branch decision.
pub fn plan_pbft_manager_state_action(
    fact: PbftManagerStateActionFact,
) -> PbftManagerStateActionPlan {
    if fact.state == PbftManagerRuntimeStateCode::Unknown {
        return reject_state_action_plan(
            PbftManagerStateActionStatus::InvalidState,
            "PBFT_MANAGER_STATE_ACTION_UNKNOWN_STATE",
        );
    }
    if fact.period == 0 || fact.round == 0 || fact.step == 0 {
        return reject_state_action_plan(
            PbftManagerStateActionStatus::InvalidFact,
            "PBFT_MANAGER_STATE_ACTION_INVALID_CURSOR",
        );
    }

    match fact.state {
        PbftManagerRuntimeStateCode::ValueProposal => plan_value_proposal_state_action(&fact),
        PbftManagerRuntimeStateCode::Filter => plan_filter_state_action(&fact),
        PbftManagerRuntimeStateCode::Certify => plan_certify_state_action(&fact),
        PbftManagerRuntimeStateCode::Finish => plan_first_finish_state_action(&fact),
        PbftManagerRuntimeStateCode::FinishPolling => plan_second_finish_state_action(&fact),
        PbftManagerRuntimeStateCode::Unknown => unreachable!("unknown state rejected above"),
    }
}

fn previous_round_starts_from_null(fact: &PbftManagerStateActionFact) -> bool {
    fact.round == 1 || fact.has_previous_round_next_null
}

fn plan_value_proposal_state_action(
    fact: &PbftManagerStateActionFact,
) -> PbftManagerStateActionPlan {
    if previous_round_starts_from_null(fact) {
        return ready_state_action_plan(
            PbftManagerStateActionIntent::ProposeNewBlock,
            [0; 32],
            PbftManagerStateActionIntent::Noop,
            [0; 32],
            false,
            false,
        );
    }

    if fact.has_previous_round_next_value {
        return ready_state_action_plan(
            PbftManagerStateActionIntent::ReproposePreviousRoundNextValue,
            fact.previous_round_next_value_hash,
            PbftManagerStateActionIntent::Noop,
            [0; 32],
            false,
            false,
        );
    }

    reject_state_action_plan(
        PbftManagerStateActionStatus::InvalidFact,
        "PBFT_MANAGER_VALUE_PROPOSAL_MISSING_PREVIOUS_ROUND_STARTING_VALUE",
    )
}

fn plan_filter_state_action(fact: &PbftManagerStateActionFact) -> PbftManagerStateActionPlan {
    if previous_round_starts_from_null(fact) {
        return ready_state_action_plan(
            PbftManagerStateActionIntent::IdentifyLeaderAndSoftVote,
            [0; 32],
            PbftManagerStateActionIntent::Noop,
            [0; 32],
            false,
            false,
        );
    }

    if fact.has_previous_round_next_value {
        return ready_state_action_plan(
            PbftManagerStateActionIntent::SoftVotePreviousRoundNextValue,
            fact.previous_round_next_value_hash,
            PbftManagerStateActionIntent::Noop,
            [0; 32],
            false,
            false,
        );
    }

    ready_state_action_plan(
        PbftManagerStateActionIntent::Noop,
        [0; 32],
        PbftManagerStateActionIntent::Noop,
        [0; 32],
        false,
        false,
    )
}

fn plan_certify_state_action(fact: &PbftManagerStateActionFact) -> PbftManagerStateActionPlan {
    let finish_threshold = i128::from(fact.deadline_ms) - i128::from(fact.polling_interval_ms);
    let go_finish_state = i128::from(fact.elapsed_round_ms) > finish_threshold;
    if go_finish_state {
        return ready_state_action_plan(
            PbftManagerStateActionIntent::GoFinish,
            [0; 32],
            PbftManagerStateActionIntent::Noop,
            [0; 32],
            true,
            false,
        );
    }

    if fact.elapsed_round_ms < fact.current_round_lambda_ms.saturating_mul(2) {
        return ready_state_action_plan(
            PbftManagerStateActionIntent::Noop,
            [0; 32],
            PbftManagerStateActionIntent::Noop,
            [0; 32],
            false,
            false,
        );
    }

    if fact.has_cert_voted_block || !fact.has_current_round_soft_value {
        return ready_state_action_plan(
            PbftManagerStateActionIntent::Noop,
            [0; 32],
            PbftManagerStateActionIntent::Noop,
            [0; 32],
            false,
            false,
        );
    }

    ready_state_action_plan(
        PbftManagerStateActionIntent::CertVoteCurrentSoftValue,
        fact.current_round_soft_value_hash,
        PbftManagerStateActionIntent::Noop,
        [0; 32],
        false,
        false,
    )
}

fn plan_first_finish_state_action(fact: &PbftManagerStateActionFact) -> PbftManagerStateActionPlan {
    if fact.has_cert_voted_block {
        return ready_state_action_plan(
            PbftManagerStateActionIntent::NextVoteCertVotedBlock,
            fact.cert_voted_block_hash,
            PbftManagerStateActionIntent::Noop,
            [0; 32],
            false,
            false,
        );
    }

    if fact.round >= 2 && fact.has_previous_round_next_null {
        return ready_state_action_plan(
            PbftManagerStateActionIntent::NextVoteNullBlock,
            [0; 32],
            PbftManagerStateActionIntent::Noop,
            [0; 32],
            false,
            false,
        );
    }

    if fact.has_previous_round_next_value {
        return ready_state_action_plan(
            PbftManagerStateActionIntent::NextVotePreviousRoundValue,
            fact.previous_round_next_value_hash,
            PbftManagerStateActionIntent::Noop,
            [0; 32],
            false,
            false,
        );
    }

    ready_state_action_plan(
        PbftManagerStateActionIntent::NextVoteNullBlock,
        [0; 32],
        PbftManagerStateActionIntent::Noop,
        [0; 32],
        false,
        false,
    )
}

fn plan_second_finish_state_action(
    fact: &PbftManagerStateActionFact,
) -> PbftManagerStateActionPlan {
    let primary = if !fact.already_next_voted_value && fact.has_current_round_soft_value {
        PbftManagerStateActionIntent::NextVoteCurrentSoftValue
    } else {
        PbftManagerStateActionIntent::Noop
    };
    let primary_hash = if primary == PbftManagerStateActionIntent::NextVoteCurrentSoftValue {
        fact.current_round_soft_value_hash
    } else {
        [0; 32]
    };

    let secondary = if !fact.has_cert_voted_block
        && !fact.already_next_voted_null
        && fact.round >= 2
        && fact.has_previous_round_next_null
    {
        PbftManagerStateActionIntent::NextVoteNullBlock
    } else {
        PbftManagerStateActionIntent::Noop
    };

    let finish_threshold =
        2 * (i128::from(fact.current_round_lambda_ms) - i128::from(fact.polling_interval_ms));
    let loop_back_finish_state = i128::from(fact.elapsed_finish_poll_ms) > finish_threshold;

    ready_state_action_plan(
        primary,
        primary_hash,
        secondary,
        [0; 32],
        false,
        loop_back_finish_state,
    )
}
