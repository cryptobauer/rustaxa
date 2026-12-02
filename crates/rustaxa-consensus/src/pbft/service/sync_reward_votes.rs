//! Selects reward votes and binds their reports to the exact sync request.

use super::*;

impl PbftService {
    /// Reports one external status and performs any resulting reward selection.
    ///
    /// The predecessor report and reward-request capture share one manager
    /// critical section. If the transition requests reward votes, verified-vote
    /// selection runs after releasing the manager lock and exact-reports using
    /// the captured generation, cursor, period, and ordered hashes. Accepted
    /// records are returned in request order. Deterministic rejection exposes
    /// no records; infrastructure failure exact-aborts; stale success or
    /// failure returns `None` without consuming a replacement session.
    pub fn report_pbft_sync_admission_status_with_reward_votes(
        &self,
        cursor: u32,
        check: crate::pbft::sync::PbftSyncProcessRuntimeNextCheck,
        final_chain_status: crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus,
        fact_status: crate::pbft::sync::PbftSyncFactStatus,
    ) -> Option<(
        crate::pbft::sync::PbftSyncAdmissionSessionStep,
        Vec<crate::pbft_vote_payload::PbftVotePayloadRecord>,
    )> {
        self.report_pbft_sync_admission_status_with_reward_votes_with(
            cursor,
            check,
            final_chain_status,
            fact_status,
            || {},
        )
    }

    pub(super) fn report_pbft_sync_admission_status_with_reward_votes_with(
        &self,
        cursor: u32,
        check: crate::pbft::sync::PbftSyncProcessRuntimeNextCheck,
        final_chain_status: crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus,
        fact_status: crate::pbft::sync::PbftSyncFactStatus,
        after_capture: impl FnOnce(),
    ) -> Option<(
        crate::pbft::sync::PbftSyncAdmissionSessionStep,
        Vec<crate::pbft_vote_payload::PbftVotePayloadRecord>,
    )> {
        let (step, identity) = self
            .manager
            .report_pbft_sync_admission_status_and_capture_reward_request(
                cursor,
                check,
                final_chain_status,
                fact_status,
            )?;
        let Some(identity) = identity else {
            return Some((step, Vec::new()));
        };
        after_capture();
        self.select_and_report_pbft_sync_reward_votes(identity)
    }

    /// Selects reward-vote payloads for the exact active PBFT sync request.
    ///
    /// Generation, cursor, block period, and ordered reward hashes are captured
    /// under the manager lock entirely from immutable session-start facts.
    /// Native verified-vote selection runs after releasing that lock. Accepted
    /// records retain request order and are returned beside the advanced step;
    /// deterministic rejection returns an empty record list and reports the
    /// invalid fact. Infrastructure failure exact-aborts the captured session.
    /// Stale success or failure returns `None` without mutating or exposing
    /// records to a replacement session.
    pub fn validate_pbft_sync_admission_reward_votes(
        &self,
    ) -> Option<(
        crate::pbft::sync::PbftSyncAdmissionSessionStep,
        Vec<crate::pbft_vote_payload::PbftVotePayloadRecord>,
    )> {
        self.validate_pbft_sync_admission_reward_votes_with(|| {})
    }

    fn validate_pbft_sync_admission_reward_votes_with(
        &self,
        after_capture: impl FnOnce(),
    ) -> Option<(
        crate::pbft::sync::PbftSyncAdmissionSessionStep,
        Vec<crate::pbft_vote_payload::PbftVotePayloadRecord>,
    )> {
        if !self.is_ready() {
            return None;
        }
        let identity = self.manager.pbft_sync_admission_reward_request()?;
        after_capture();
        self.select_and_report_pbft_sync_reward_votes(identity)
    }

    pub(super) fn select_and_report_pbft_sync_reward_votes(
        &self,
        identity: crate::pbft::manager::PbftSyncAdmissionRewardRequestIdentity,
    ) -> Option<(
        crate::pbft::sync::PbftSyncAdmissionSessionStep,
        Vec<crate::pbft_vote_payload::PbftVotePayloadRecord>,
    )> {
        let selection = self.select_reward_vote_payloads(
            identity.block_period,
            identity.reward_vote_hashes.clone(),
        );
        match selection {
            Ok(selection) => {
                let accepted = selection.accepted;
                let step = self.manager.report_pbft_sync_admission_reward_votes_exact(
                    identity,
                    if accepted {
                        crate::pbft::sync::PbftSyncFactStatus::Valid
                    } else {
                        crate::pbft::sync::PbftSyncFactStatus::Invalid
                    },
                )?;
                Some((
                    step,
                    if accepted {
                        selection.selected_records
                    } else {
                        Vec::new()
                    },
                ))
            }
            Err(_) => self
                .manager
                .abort_pbft_sync_admission_reward_votes_exact(identity)
                .map(|step| (step, Vec::new())),
        }
    }
}
