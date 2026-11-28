//! Admits exact sync packet bytes and queues them after native validation.

use super::*;

/// Stable action returned by a native PBFT-sync ingress session.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PbftSyncIngressAction {
    EnqueuedContinue = 0,
    Duplicate = 1,
    SyncComplete = 2,
    Drop = 3,
    StopSyncing = 4,
    Malicious = 5,
    QueueRejected = 6,
    AwaitingSlashing = 7,
}

impl PbftSyncIngressAction {
    /// Returns the stable CXX action code.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Terminal or resumable result of one native PBFT-sync packet ingress session.
///
/// Packet facts are decoded from the exact wire payload and remain immutable
/// while sequential certificate admission pauses for an executable slashing
/// transaction. `AwaitingSlashing` is the only resumable action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PbftSyncIngressStep {
    pub action: PbftSyncIngressAction,
    pub error_code: String,
    pub source_payload_id: u64,
    pub block_hash: H256,
    pub period: u64,
    pub max_dag_level: u64,
    pub last_block: bool,
    pub current_cert_present: bool,
    pub slashing_transaction_effect: Option<SlashingTransactionEffect>,
}

impl PbftService {
    /// Begins or replaces the application-owned PBFT-sync ingress session.
    ///
    /// Native prechecks run before certificate signature recovery and preserve
    /// duplicate/drop precedence. A non-empty native queue bypasses weighted
    /// admission and enqueues the decoded exact child/current-certificate
    /// bytes. An empty queue admits previous-certificate votes sequentially;
    /// the returned step pauses only for an executable slashing transaction.
    pub fn begin_pbft_sync_ingress(
        &self,
        final_chain: &FinalChain,
        packet_rlp: &[u8],
        source: PbftSyncIngressSource,
        slashing_submitters: Vec<SlashingSubmitterIdentity>,
    ) -> Result<PbftSyncIngressStep> {
        let PbftSyncIngressSource {
            payload_id: source_payload_id,
            peer_id: source_peer_id,
            generation: sync_generation,
        } = source;
        {
            let mut ingress = self
                .sync_ingress
                .lock()
                .map_err(|_| anyhow::anyhow!("PBFT_SYNC_INGRESS_LOCK_POISONED"))?;
            if sync_generation != 0
                && ingress.as_ref().is_some_and(|pending| {
                    pending.source.peer_id == source_peer_id
                        && pending.source.generation == sync_generation
                        && pending.pending_slashing.is_some()
                })
            {
                return Ok(Self::dropped_sync_ingress(
                    source_payload_id,
                    "PBFT_SYNC_INGRESS_AWAITING_SLASHING_REPORT",
                ));
            }
            *ingress = None;
        }
        let decision = self
            .network
            .precheck_pbft_sync_packet(packet_rlp, source_payload_id)?;
        let decoded = decode_pbft_sync_packet_precheck(packet_rlp).ok();
        if decision.status != NETWORK_INGRESS_STATUS_ACCEPTED {
            let action = match decision.status {
                NETWORK_INGRESS_STATUS_PBFT_SYNC_DUPLICATE_BLOCK => {
                    PbftSyncIngressAction::Duplicate
                }
                NETWORK_INGRESS_STATUS_PBFT_SYNC_COMPLETE => PbftSyncIngressAction::SyncComplete,
                NETWORK_INGRESS_STATUS_PBFT_SYNC_MALICIOUS => PbftSyncIngressAction::Malicious,
                _ => PbftSyncIngressAction::Drop,
            };
            return Ok(Self::sync_ingress_step(
                decoded.as_ref(),
                source_payload_id,
                action,
                decision.error_code,
                None,
            ));
        }
        let mut packet = decoded.ok_or_else(|| anyhow::anyhow!("PBFT_SYNC_INGRESS_DECODE_LOST"))?;
        packet.period_data.entry.source_peer_id = source_peer_id;
        *self
            .sync_ingress
            .lock()
            .map_err(|_| anyhow::anyhow!("PBFT_SYNC_INGRESS_LOCK_POISONED"))? =
            Some(PbftSyncIngressSession {
                packet,
                source,
                next_vote: 0,
                slashing_submitters,
                pending_slashing: None,
            });
        self.advance_pbft_sync_ingress(final_chain)
    }

    /// Reports the pending slashing insertion result and immediately advances.
    ///
    /// The proof hash must equal the current executable effect. Successful
    /// insertion updates duplicate protection; a failed insertion stays
    /// retryable by the slashing planner but does not reorder later certificate
    /// admissions. No FinalChain reference is retained after this call.
    pub fn report_pbft_sync_ingress_slashing(
        &self,
        final_chain: &FinalChain,
        proof_hash: H256,
        transaction_inserted: bool,
        source: PbftSyncIngressSource,
    ) -> Result<PbftSyncIngressStep> {
        {
            let mut ingress = self
                .sync_ingress
                .lock()
                .map_err(|_| anyhow::anyhow!("PBFT_SYNC_INGRESS_LOCK_POISONED"))?;
            if source.generation != 0
                && !ingress.as_ref().is_some_and(|pending| {
                    pending.source == source
                        && pending
                            .pending_slashing
                            .as_ref()
                            .is_some_and(|effect| effect.proof_hash == proof_hash)
                })
            {
                return Ok(Self::dropped_sync_ingress(
                    source.payload_id,
                    "PBFT_SYNC_INGRESS_STALE_SLASHING_REPORT",
                ));
            }
            let session = ingress
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("PBFT_SYNC_INGRESS_NO_SESSION"))?;
            let pending = session
                .pending_slashing
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("PBFT_SYNC_INGRESS_NOT_AWAITING_SLASHING"))?;
            anyhow::ensure!(
                pending.proof_hash == proof_hash,
                "PBFT_SYNC_INGRESS_SLASHING_PROOF_HASH_MISMATCH"
            );
            self.report_verified_vote_slashing_transaction_submission(
                proof_hash,
                transaction_inserted,
            )?;
            session.pending_slashing = None;
        }
        self.advance_pbft_sync_ingress(final_chain)
    }

    fn advance_pbft_sync_ingress(&self, final_chain: &FinalChain) -> Result<PbftSyncIngressStep> {
        let mut ingress = self
            .sync_ingress
            .lock()
            .map_err(|_| anyhow::anyhow!("PBFT_SYNC_INGRESS_LOCK_POISONED"))?;
        let session = ingress
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("PBFT_SYNC_INGRESS_NO_SESSION"))?;
        if session.pending_slashing.is_some() {
            return Err(anyhow::anyhow!(
                "PBFT_SYNC_INGRESS_AWAITING_SLASHING_REPORT"
            ));
        }

        if !self.period_data_queue_snapshot()?.empty {
            let outcome = self.push_sync_ingress_packet(session, None)?;
            let action = if outcome.accepted {
                PbftSyncIngressAction::EnqueuedContinue
            } else {
                PbftSyncIngressAction::QueueRejected
            };
            let step = Self::sync_ingress_step(
                Some(&session.packet),
                session.source.payload_id,
                action,
                if outcome.accepted {
                    String::new()
                } else {
                    "PBFT_SYNC_INGRESS_QUEUE_REJECTED".into()
                },
                None,
            );
            *ingress = None;
            return Ok(step);
        }

        while session.next_vote
            < session
                .packet
                .period_data
                .entry
                .previous_cert_vote_rlps
                .len()
        {
            let vote =
                session.packet.period_data.entry.previous_cert_vote_rlps[session.next_vote].clone();
            let manager = self.manager_snapshot();
            let result = self.admit_and_persist_verified_vote_with_external_slashing_facts(
                final_chain,
                &vote,
                PbftVoteAdmissionValidationRequest {
                    strict_vrf: true,
                    committee_size: self.committee_size,
                    number_of_proposers: self.number_of_proposers,
                    has_preverified_weight: false,
                    preverified_weight: 0,
                },
                PbftVoteEventFactFlags {
                    vote_already_known: false,
                    carries_proposed_block: false,
                    valid_stale_reward_vote: true,
                },
                PbftVoteProgressContext {
                    current_period: manager.period,
                    current_round: manager.round,
                    max_future_period_delta: 0,
                    two_t_plus_one_threshold: None,
                    require_proposed_block_sidecar: false,
                    slashing_enabled: self.slashing_enabled,
                },
                &session.slashing_submitters,
            )?;
            if !result.validation.accepted {
                let step = Self::sync_ingress_step(
                    Some(&session.packet),
                    session.source.payload_id,
                    PbftSyncIngressAction::Malicious,
                    result.validation.error_code.into(),
                    None,
                );
                *ingress = None;
                return Ok(step);
            }
            if result.transaction.persistence_required && !result.transaction.transition_published {
                let step = Self::sync_ingress_step(
                    Some(&session.packet),
                    session.source.payload_id,
                    PbftSyncIngressAction::QueueRejected,
                    result.transaction.persistence_error_code,
                    None,
                );
                *ingress = None;
                return Ok(step);
            }
            session.next_vote += 1;
            if let Some(effect) = result
                .slashing_transaction_effect
                .filter(|effect| effect.status.as_u8() == 0)
            {
                session.pending_slashing = Some(effect.clone());
                return Ok(Self::sync_ingress_step(
                    Some(&session.packet),
                    session.source.payload_id,
                    PbftSyncIngressAction::AwaitingSlashing,
                    String::new(),
                    Some(effect),
                ));
            }
        }

        let block = &session.packet.period_data.entry;
        let rewards =
            self.select_reward_vote_payloads(block.period, block.reward_vote_hashes.clone())?;
        if !rewards.accepted {
            let action = classify_sync_reward_failure(block.period, self.reward_vote_period()?);
            let step = Self::sync_ingress_step(
                Some(&session.packet),
                session.source.payload_id,
                action,
                rewards.status.legacy_error_code().into(),
                None,
            );
            *ingress = None;
            return Ok(step);
        }
        let weighted_votes = rewards
            .selected_records
            .into_iter()
            .map(|record| record.vote_rlp)
            .collect();
        let outcome = self.push_sync_ingress_packet(session, Some(weighted_votes))?;
        let action = if outcome.accepted {
            PbftSyncIngressAction::EnqueuedContinue
        } else {
            PbftSyncIngressAction::QueueRejected
        };
        let step = Self::sync_ingress_step(
            Some(&session.packet),
            session.source.payload_id,
            action,
            if outcome.accepted {
                String::new()
            } else {
                "PBFT_SYNC_INGRESS_QUEUE_REJECTED".into()
            },
            None,
        );
        *ingress = None;
        Ok(step)
    }

    fn push_sync_ingress_packet(
        &self,
        session: &PbftSyncIngressSession,
        weighted_previous_cert_votes: Option<Vec<Vec<u8>>>,
    ) -> Result<PeriodDataQueuePushOutcome> {
        let mut entry = session.packet.period_data.entry.clone();
        entry.source_peer_id = session.source.peer_id;
        if let Some(votes) = weighted_previous_cert_votes {
            entry.previous_cert_vote_rlps = votes;
            entry.previous_cert_first_vote_has_weight = !entry.previous_cert_vote_rlps.is_empty();
        }
        let chain_size = self.pbft_chain_head().size;
        self.push_period_data_queue(PeriodDataQueuePushRequest {
            entry,
            max_pbft_size: chain_size,
            current_block_cert_vote_rlps: session
                .packet
                .period_data
                .current_block_cert_vote_rlps
                .clone(),
        })
    }

    pub(crate) fn dropped_sync_ingress(
        source_payload_id: u64,
        error_code: impl Into<String>,
    ) -> PbftSyncIngressStep {
        Self::sync_ingress_step(
            None,
            source_payload_id,
            PbftSyncIngressAction::Drop,
            error_code.into(),
            None,
        )
    }

    fn sync_ingress_step(
        packet: Option<&DecodedPbftSyncPacketPrecheck>,
        source_payload_id: u64,
        action: PbftSyncIngressAction,
        error_code: String,
        slashing_transaction_effect: Option<SlashingTransactionEffect>,
    ) -> PbftSyncIngressStep {
        PbftSyncIngressStep {
            action,
            error_code,
            source_payload_id,
            block_hash: packet
                .map(|packet| packet.period_data.entry.block_hash)
                .unwrap_or_default(),
            period: packet
                .map(|packet| packet.period_data.entry.period)
                .unwrap_or_default(),
            max_dag_level: packet
                .map(|packet| packet.max_dag_level)
                .unwrap_or_default(),
            last_block: packet.map(|packet| packet.last_block).unwrap_or(false),
            current_cert_present: packet
                .map(|packet| packet.current_cert_votes_present)
                .unwrap_or(false),
            slashing_transaction_effect,
        }
    }
}
