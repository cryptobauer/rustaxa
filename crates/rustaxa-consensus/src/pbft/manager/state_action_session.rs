//! Orders state action effects and advances after a matching report.

use super::*;

/// Rust-owned cursor for ordered PBFT manager state-action effects.
///
/// The session wraps `PbftManagerStateActionEffectPlan` and exposes one effect
/// at a time. The application runtime must report each effect before Rust
/// advances, preserving state-action ordering while exact physical operations
/// use their named host leaf ports.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PbftManagerStateActionEffectSession {
    /// Planned effects and state flags.
    pub plan: PbftManagerStateActionEffectPlan,
    pub(super) cursor: usize,
    pub(super) status: PbftManagerStateActionSessionStatus,
    pub(super) pending: Option<PbftManagerStateActionEffect>,
}

/// Plans one PBFT manager state action as ordered effects.
///
/// This function is side-effect-free. It preserves the same deterministic
/// decision table as `plan_pbft_manager_state_action`, then converts non-noop
/// primary and secondary intents into ordered effects for a shared C++ executor
/// loop. C++ remains responsible for resolving live block/vote sidecars,
/// generating and placing votes, persisting compatibility state, and gossiping
/// generated votes.
pub fn plan_pbft_manager_state_action_effects(
    fact: PbftManagerStateActionFact,
) -> PbftManagerStateActionEffectPlan {
    let plan = plan_pbft_manager_state_action(fact.clone());
    let mut effects = Vec::with_capacity(2);
    if plan.primary_intent != PbftManagerStateActionIntent::Noop {
        effects.push(pbft_manager_state_action_effect(
            &fact,
            plan.primary_intent,
            plan.primary_hash,
        ));
    }
    if plan.secondary_intent != PbftManagerStateActionIntent::Noop {
        effects.push(pbft_manager_state_action_effect(
            &fact,
            plan.secondary_intent,
            plan.secondary_hash,
        ));
    }

    PbftManagerStateActionEffectPlan {
        status: plan.status,
        effects,
        go_finish_state: plan.go_finish_state,
        loop_back_finish_state: plan.loop_back_finish_state,
        error_code: plan.error_code,
    }
}

fn pbft_manager_state_action_effect(
    fact: &PbftManagerStateActionFact,
    intent: PbftManagerStateActionIntent,
    hash: [u8; 32],
) -> PbftManagerStateActionEffect {
    let request_proposed_block_sidecar =
        pbft_manager_state_action_intent_requires_proposed_block_sidecar(intent);
    PbftManagerStateActionEffect {
        intent,
        hash,
        request_proposed_block_sidecar,
        proposed_block_sidecar_hash: if request_proposed_block_sidecar {
            hash
        } else {
            [0; 32]
        },
        proposed_block_sidecar_period: if request_proposed_block_sidecar {
            fact.period
        } else {
            0
        },
    }
}

fn pbft_manager_state_action_intent_requires_proposed_block_sidecar(
    intent: PbftManagerStateActionIntent,
) -> bool {
    matches!(
        intent,
        PbftManagerStateActionIntent::ReproposePreviousRoundNextValue
            | PbftManagerStateActionIntent::SoftVotePreviousRoundNextValue
            | PbftManagerStateActionIntent::CertVoteCurrentSoftValue
            | PbftManagerStateActionIntent::NextVoteCertVotedBlock
            | PbftManagerStateActionIntent::NextVotePreviousRoundValue
            | PbftManagerStateActionIntent::NextVoteCurrentSoftValue
    )
}

fn state_action_session_step(
    status: PbftManagerStateActionSessionStatus,
    cursor: usize,
    effect: Option<PbftManagerStateActionEffect>,
    plan: &PbftManagerStateActionEffectPlan,
    error_code: String,
) -> PbftManagerStateActionSessionStep {
    PbftManagerStateActionSessionStep {
        status,
        cursor: u32::try_from(cursor).unwrap_or(u32::MAX),
        has_effect: effect.is_some(),
        effect: effect.unwrap_or(PbftManagerStateActionEffect {
            intent: PbftManagerStateActionIntent::Noop,
            hash: [0; 32],
            request_proposed_block_sidecar: false,
            proposed_block_sidecar_hash: [0; 32],
            proposed_block_sidecar_period: 0,
        }),
        go_finish_state: plan.go_finish_state,
        loop_back_finish_state: plan.loop_back_finish_state,
        complete: status != PbftManagerStateActionSessionStatus::Active,
        can_continue: matches!(
            status,
            PbftManagerStateActionSessionStatus::Active
                | PbftManagerStateActionSessionStatus::Complete
        ),
        error_code,
    }
}

/// Creates a Rust-owned state-action effect session from compact C++ facts.
///
/// The session owns the ordered effect cursor. Rejected fact bundles produce a
/// terminal session whose first `next` call returns `RejectedFact`.
pub fn create_pbft_manager_state_action_effect_session(
    fact: PbftManagerStateActionFact,
) -> PbftManagerStateActionEffectSession {
    let plan = plan_pbft_manager_state_action_effects(fact);
    let status = if plan.status == PbftManagerStateActionStatus::Ready {
        PbftManagerStateActionSessionStatus::Active
    } else {
        PbftManagerStateActionSessionStatus::RejectedFact
    };
    PbftManagerStateActionEffectSession {
        plan,
        cursor: 0,
        status,
        pending: None,
    }
}

/// Returns the next state-action effect requested by Rust.
///
/// Edge behavior:
/// - A no-op plan completes immediately.
/// - Calling `next` while an effect is pending returns the same pending effect
///   until C++ reports it.
/// - Rejected or executor-failed sessions return terminal steps.
pub fn next_pbft_manager_state_action_effect_session(
    session: &mut PbftManagerStateActionEffectSession,
) -> PbftManagerStateActionSessionStep {
    if session.status != PbftManagerStateActionSessionStatus::Active {
        return state_action_session_step(
            session.status,
            session.cursor,
            None,
            &session.plan,
            session.plan.error_code.clone(),
        );
    }
    if let Some(effect) = session.pending.clone() {
        return state_action_session_step(
            PbftManagerStateActionSessionStatus::Active,
            session.cursor,
            Some(effect),
            &session.plan,
            String::new(),
        );
    }
    if session.cursor >= session.plan.effects.len() {
        session.status = PbftManagerStateActionSessionStatus::Complete;
        return state_action_session_step(
            session.status,
            session.cursor,
            None,
            &session.plan,
            String::new(),
        );
    }

    let effect = session.plan.effects[session.cursor].clone();
    session.pending = Some(effect.clone());
    state_action_session_step(
        PbftManagerStateActionSessionStatus::Active,
        session.cursor,
        Some(effect),
        &session.plan,
        String::new(),
    )
}

/// Reports one C++-executed state-action effect and advances the Rust cursor.
///
/// Rust validates that the report matches the pending cursor and intent before
/// accepting it. Executor rejection is terminal; successful reports advance to
/// the next effect or complete the session.
pub fn report_pbft_manager_state_action_effect_session(
    session: &mut PbftManagerStateActionEffectSession,
    report: PbftManagerStateActionEffectReport,
) -> PbftManagerStateActionSessionStep {
    if session.status != PbftManagerStateActionSessionStatus::Active {
        return state_action_session_step(
            session.status,
            session.cursor,
            None,
            &session.plan,
            session.plan.error_code.clone(),
        );
    }
    let Some(pending) = session.pending.clone() else {
        session.status = PbftManagerStateActionSessionStatus::EffectMismatch;
        return state_action_session_step(
            session.status,
            session.cursor,
            None,
            &session.plan,
            "PBFT_MANAGER_STATE_ACTION_EFFECT_REPORT_WITHOUT_PENDING_EFFECT".to_string(),
        );
    };
    if report.cursor as usize != session.cursor || report.intent != pending.intent {
        session.status = PbftManagerStateActionSessionStatus::EffectMismatch;
        return state_action_session_step(
            session.status,
            session.cursor,
            None,
            &session.plan,
            "PBFT_MANAGER_STATE_ACTION_EFFECT_REPORT_MISMATCH".to_string(),
        );
    }
    if report.result == PbftManagerStateActionEffectResultCode::Unknown {
        session.status = PbftManagerStateActionSessionStatus::InvalidReport;
        return state_action_session_step(
            session.status,
            session.cursor,
            None,
            &session.plan,
            "PBFT_MANAGER_STATE_ACTION_EFFECT_UNKNOWN_RESULT".to_string(),
        );
    }
    session.pending = None;
    if report.result == PbftManagerStateActionEffectResultCode::ExecutorError {
        session.status = PbftManagerStateActionSessionStatus::ContractError;
        return state_action_session_step(
            session.status,
            session.cursor,
            None,
            &session.plan,
            if report.error_code.is_empty() {
                "PBFT_MANAGER_STATE_ACTION_EFFECT_EXECUTOR_ERROR".to_string()
            } else {
                report.error_code
            },
        );
    }
    if matches!(
        report.result,
        PbftManagerStateActionEffectResultCode::SkippedMissingLiveObject
            | PbftManagerStateActionEffectResultCode::RejectedLiveCheck
    ) {
        session.status = PbftManagerStateActionSessionStatus::EffectFailed;
        return state_action_session_step(
            session.status,
            session.cursor,
            None,
            &session.plan,
            if report.error_code.is_empty() {
                "PBFT_MANAGER_STATE_ACTION_EFFECT_FAILED".to_string()
            } else {
                report.error_code
            },
        );
    }
    session.cursor += 1;
    next_pbft_manager_state_action_effect_session(session)
}
