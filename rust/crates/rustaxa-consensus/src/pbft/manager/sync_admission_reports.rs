//! Binds FinalChain, reward and transaction reports to the active sync request.

use super::*;

/// Exact identity of one pending native sync pillar-vote validation request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PbftSyncAdmissionPillarRequestIdentity {
    /// Manager-owned admission generation captured with the pending request.
    pub generation: u64,
    /// Exact session cursor requesting pillar-vote validation.
    pub cursor: u32,
    /// PBFT block period whose pillar votes must be admitted.
    pub required_votes_period: u64,
}

/// Exact identity of one pending native sync FinalChain-hash request.
///
/// Generation and cursor prevent an unlocked lookup from entering a
/// replacement session. Block period and candidate hash bind completion to the
/// immutable queued-block facts captured at admission start.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PbftSyncAdmissionFinalChainHashRequestIdentity {
    /// Manager-owned admission generation captured with the pending request.
    pub generation: u64,
    /// Exact session cursor requesting FinalChain validation.
    pub cursor: u32,
    /// PBFT block period used by the delayed FinalChain hash lookup.
    pub block_period: u64,
    /// FinalChain hash declared by the queued PBFT block.
    pub candidate_final_chain_hash: H256,
}

/// Exact identity of one pending native sync reward-vote selection request.
///
/// Generation and cursor prevent an unlocked completion from entering a
/// replacement or advanced session. Block period and ordered vote hashes bind
/// selection to the immutable queued-block facts captured at admission start.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PbftSyncAdmissionRewardRequestIdentity {
    /// Manager-owned admission generation captured with the pending request.
    pub generation: u64,
    /// Exact session cursor requesting reward-vote selection.
    pub cursor: u32,
    /// PBFT block period used by native reward selection.
    pub block_period: u64,
    /// Ordered reward-vote hashes declared by the queued PBFT block.
    pub reward_vote_hashes: Vec<H256>,
}

/// Exact identity of one pending native sync transaction-admission request.
///
/// The manager generation prevents an unlocked completion from entering a
/// replacement session. Cursor and ordered lookup hashes bind the completion
/// to the precise transaction query that was sampled under the manager lock.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PbftSyncAdmissionTransactionRequestIdentity {
    /// Manager-owned admission generation captured with the pending request.
    pub generation: u64,
    /// Exact session cursor requesting transaction validation.
    pub cursor: u32,
    /// Ordered DAG transaction hashes requiring finalized-state lookup.
    pub finalized_lookup_hashes: Vec<H256>,
}

impl PbftManagerService {
    /// Captures the exact pending sync FinalChain-hash request under one lock.
    ///
    /// The returned copy may cross the FinalChain storage boundary without
    /// retaining the manager guard. `None` means no FinalChain check is pending.
    pub(crate) fn pbft_sync_admission_final_chain_hash_request(
        &self,
    ) -> Option<super::PbftSyncAdmissionFinalChainHashRequestIdentity> {
        let manager = self.lock();
        let (cursor, block_period, candidate_final_chain_hash) =
            crate::pbft::sync::pbft_sync_admission_final_chain_hash_request(
                manager.pbft_sync_admission_session.as_ref()?,
            )?;
        Some(PbftSyncAdmissionFinalChainHashRequestIdentity {
            generation: manager.pbft_sync_admission_generation,
            cursor,
            block_period,
            candidate_final_chain_hash,
        })
    }

    /// Exact-reports FinalChain status and atomically captures reward continuation.
    ///
    /// Generation, cursor, period, and candidate hash are revalidated before
    /// mutation. Reporting and resulting reward-identity capture share the same
    /// manager guard. Stale completion returns `None` without touching a
    /// replacement session or sync queue.
    pub(crate) fn report_pbft_sync_admission_final_chain_hash_exact(
        &self,
        identity: PbftSyncAdmissionFinalChainHashRequestIdentity,
        status: crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus,
    ) -> Option<(
        crate::pbft::sync::PbftSyncAdmissionSessionStep,
        Option<PbftSyncAdmissionRewardRequestIdentity>,
    )> {
        let mut runtime = self.lock();
        if runtime.pbft_sync_admission_generation != identity.generation {
            return None;
        }
        let current = crate::pbft::sync::pbft_sync_admission_final_chain_hash_request(
            runtime.pbft_sync_admission_session.as_ref()?,
        )?;
        if current
            != (
                identity.cursor,
                identity.block_period,
                identity.candidate_final_chain_hash,
            )
        {
            return None;
        }
        let mut step = crate::pbft::sync::report_pbft_sync_admission_status(
            runtime.pbft_sync_admission_session.as_mut()?,
            identity.cursor,
            crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::ValidateFinalChainHash,
            status,
            crate::pbft::sync::PbftSyncFactStatus::NotChecked,
        );
        apply_native_pbft_sync_queue_effects(&mut runtime, &mut step);
        let reward_identity = crate::pbft::sync::pbft_sync_admission_reward_request(
            runtime.pbft_sync_admission_session.as_ref()?,
        )
        .map(|(cursor, block_period, reward_vote_hashes)| {
            PbftSyncAdmissionRewardRequestIdentity {
                generation: runtime.pbft_sync_admission_generation,
                cursor,
                block_period,
                reward_vote_hashes,
            }
        });
        clear_terminal_pbft_sync_admission(&mut runtime, &step);
        Some((step, reward_identity))
    }

    /// Aborts only the exact sync FinalChain request that failed internally.
    ///
    /// A stale failure returns `None` without consuming a replacement session;
    /// an exact failure consumes the active session with the normal abort code.
    pub(crate) fn abort_pbft_sync_admission_final_chain_hash_exact(
        &self,
        identity: PbftSyncAdmissionFinalChainHashRequestIdentity,
    ) -> Option<crate::pbft::sync::PbftSyncAdmissionSessionStep> {
        let mut runtime = self.lock();
        if runtime.pbft_sync_admission_generation != identity.generation {
            return None;
        }
        let current = crate::pbft::sync::pbft_sync_admission_final_chain_hash_request(
            runtime.pbft_sync_admission_session.as_ref()?,
        )?;
        if current
            != (
                identity.cursor,
                identity.block_period,
                identity.candidate_final_chain_hash,
            )
        {
            return None;
        }
        let step = crate::pbft::sync::abort_pbft_sync_admission_session(
            runtime.pbft_sync_admission_session.as_mut()?,
        );
        runtime.pbft_sync_admission_session = None;
        Some(step)
    }

    /// Captures the exact pending sync reward-vote request under the manager lock.
    ///
    /// The returned owned identity may cross the verified-vote lock without
    /// retaining the manager guard. `None` means no reward check is pending.
    pub(crate) fn pbft_sync_admission_reward_request(
        &self,
    ) -> Option<PbftSyncAdmissionRewardRequestIdentity> {
        let manager = self.lock();
        let (cursor, block_period, reward_vote_hashes) =
            crate::pbft::sync::pbft_sync_admission_reward_request(
                manager.pbft_sync_admission_session.as_ref()?,
            )?;
        Some(PbftSyncAdmissionRewardRequestIdentity {
            generation: manager.pbft_sync_admission_generation,
            cursor,
            block_period,
            reward_vote_hashes,
        })
    }

    /// Reports one predecessor status and captures a resulting reward request atomically.
    ///
    /// The status transition, queue effects, terminal cleanup, and generation-
    /// bound reward identity sampling share one manager guard. Therefore no
    /// replacement session can enter between advancing to `CheckRewardVotes`
    /// and capturing the immutable period/hash request. The optional identity
    /// is present only when the returned active step requests reward selection.
    pub(crate) fn report_pbft_sync_admission_status_and_capture_reward_request(
        &self,
        cursor: u32,
        check: crate::pbft::sync::PbftSyncProcessRuntimeNextCheck,
        final_chain_status: crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus,
        fact_status: crate::pbft::sync::PbftSyncFactStatus,
    ) -> Option<(
        crate::pbft::sync::PbftSyncAdmissionSessionStep,
        Option<PbftSyncAdmissionRewardRequestIdentity>,
    )> {
        let mut runtime = self.lock();
        let mut step = crate::pbft::sync::report_pbft_sync_admission_status(
            runtime.pbft_sync_admission_session.as_mut()?,
            cursor,
            check,
            final_chain_status,
            fact_status,
        );
        apply_native_pbft_sync_queue_effects(&mut runtime, &mut step);
        let reward_identity = crate::pbft::sync::pbft_sync_admission_reward_request(
            runtime.pbft_sync_admission_session.as_ref()?,
        )
        .map(|(cursor, block_period, reward_vote_hashes)| {
            PbftSyncAdmissionRewardRequestIdentity {
                generation: runtime.pbft_sync_admission_generation,
                cursor,
                block_period,
                reward_vote_hashes,
            }
        });
        clear_terminal_pbft_sync_admission(&mut runtime, &step);
        Some((step, reward_identity))
    }

    /// Reports reward selection only to the exact session that requested it.
    ///
    /// Generation, cursor, period, and ordered hashes are revalidated before
    /// mutation. Stale completion returns `None` and leaves any replacement
    /// session and sync queue untouched.
    pub(crate) fn report_pbft_sync_admission_reward_votes_exact(
        &self,
        identity: PbftSyncAdmissionRewardRequestIdentity,
        status: crate::pbft::sync::PbftSyncFactStatus,
    ) -> Option<crate::pbft::sync::PbftSyncAdmissionSessionStep> {
        let mut runtime = self.lock();
        if runtime.pbft_sync_admission_generation != identity.generation {
            return None;
        }
        let current = crate::pbft::sync::pbft_sync_admission_reward_request(
            runtime.pbft_sync_admission_session.as_ref()?,
        )?;
        if current
            != (
                identity.cursor,
                identity.block_period,
                identity.reward_vote_hashes,
            )
        {
            return None;
        }
        let mut step = crate::pbft::sync::report_pbft_sync_admission_status(
            runtime.pbft_sync_admission_session.as_mut()?,
            identity.cursor,
            crate::pbft::sync::PbftSyncProcessRuntimeNextCheck::CheckRewardVotes,
            crate::pbft::sync::PbftSyncRuntimeFinalChainHashStatus::NotChecked,
            status,
        );
        apply_native_pbft_sync_queue_effects(&mut runtime, &mut step);
        clear_terminal_pbft_sync_admission(&mut runtime, &step);
        Some(step)
    }

    /// Aborts only the exact sync reward-vote request that failed internally.
    ///
    /// A stale failure returns `None` without consuming a replacement session;
    /// an exact failure consumes the active session with the normal abort code.
    pub(crate) fn abort_pbft_sync_admission_reward_votes_exact(
        &self,
        identity: PbftSyncAdmissionRewardRequestIdentity,
    ) -> Option<crate::pbft::sync::PbftSyncAdmissionSessionStep> {
        let mut runtime = self.lock();
        if runtime.pbft_sync_admission_generation != identity.generation {
            return None;
        }
        let current = crate::pbft::sync::pbft_sync_admission_reward_request(
            runtime.pbft_sync_admission_session.as_ref()?,
        )?;
        if current
            != (
                identity.cursor,
                identity.block_period,
                identity.reward_vote_hashes,
            )
        {
            return None;
        }
        let step = crate::pbft::sync::abort_pbft_sync_admission_session(
            runtime.pbft_sync_admission_session.as_mut()?,
        );
        runtime.pbft_sync_admission_session = None;
        Some(step)
    }

    /// Captures one exact pending sync transaction request under the manager lock.
    ///
    /// The returned owned identity may cross native transaction and FinalChain
    /// calls without retaining the manager guard. `None` means the active
    /// session is absent, terminal, or waiting on a different check.
    pub(crate) fn pbft_sync_admission_transaction_request(
        &self,
    ) -> Option<super::PbftSyncAdmissionTransactionRequestIdentity> {
        let manager = self.lock();
        let (cursor, finalized_lookup_hashes) =
            crate::pbft::sync::pbft_sync_admission_transaction_request(
                manager.pbft_sync_admission_session.as_ref()?,
            )?;
        Some(PbftSyncAdmissionTransactionRequestIdentity {
            generation: manager.pbft_sync_admission_generation,
            cursor,
            finalized_lookup_hashes,
        })
    }

    /// Reports transaction results only to the exact session that requested them.
    ///
    /// Generation, cursor, check, and ordered finalized-lookup hashes are
    /// revalidated before mutation. Stale completion returns `None` without
    /// consuming or otherwise changing a replacement session or sync queue.
    pub(crate) fn report_pbft_sync_admission_transactions_exact(
        &self,
        identity: PbftSyncAdmissionTransactionRequestIdentity,
        report: crate::pbft::sync::PbftSyncAdmissionTransactionReport,
    ) -> Option<crate::pbft::sync::PbftSyncAdmissionSessionStep> {
        let mut runtime = self.lock();
        if runtime.pbft_sync_admission_generation != identity.generation {
            return None;
        }
        let current = crate::pbft::sync::pbft_sync_admission_transaction_request(
            runtime.pbft_sync_admission_session.as_ref()?,
        )?;
        if current != (identity.cursor, identity.finalized_lookup_hashes.clone()) {
            return None;
        }
        let mut step = crate::pbft::sync::report_pbft_sync_admission_transactions(
            runtime.pbft_sync_admission_session.as_mut()?,
            identity.cursor,
            report,
        );
        apply_native_pbft_sync_queue_effects(&mut runtime, &mut step);
        clear_terminal_pbft_sync_admission(&mut runtime, &step);
        Some(step)
    }

    /// Aborts only the exact sync transaction request that failed externally.
    ///
    /// Generation, cursor, check, and ordered lookup hashes are revalidated
    /// before consuming the session. A stale failure returns `None` and leaves
    /// the replacement session and queue untouched.
    pub(crate) fn abort_pbft_sync_admission_transactions_exact(
        &self,
        identity: PbftSyncAdmissionTransactionRequestIdentity,
    ) -> Option<crate::pbft::sync::PbftSyncAdmissionSessionStep> {
        let mut runtime = self.lock();
        if runtime.pbft_sync_admission_generation != identity.generation {
            return None;
        }
        let current = crate::pbft::sync::pbft_sync_admission_transaction_request(
            runtime.pbft_sync_admission_session.as_ref()?,
        )?;
        if current != (identity.cursor, identity.finalized_lookup_hashes) {
            return None;
        }
        let step = crate::pbft::sync::abort_pbft_sync_admission_session(
            runtime.pbft_sync_admission_session.as_mut()?,
        );
        runtime.pbft_sync_admission_session = None;
        Some(step)
    }
}
