//! Queue and acknowledge network effects by lane.

use super::*;

pub(super) const MAX_EFFECTS_PER_DRAIN: usize = 1024;

/// Network work drain completed successfully.
pub const NETWORK_EFFECT_BATCH_STATUS_OK: u8 = 0;

/// Network effect result reports were accepted.
pub const NETWORK_EFFECT_ACK_STATUS_ACCEPTED: u8 = 0;

/// Network effect result referenced an unknown effect id.
pub const NETWORK_EFFECT_ACK_STATUS_UNKNOWN_EFFECT_ID: u8 = 1;

/// Network effect result repeated an effect id in the same report batch.
pub const NETWORK_EFFECT_ACK_STATUS_DUPLICATE_EFFECT_RESULT: u8 = 2;

/// Network effect result used an unsupported executor status code.
pub const NETWORK_EFFECT_ACK_STATUS_INVALID_RESULT_STATUS: u8 = 3;

/// Network effect result did not match the effect it claims to acknowledge.
pub const NETWORK_EFFECT_ACK_STATUS_MISMATCHED_EFFECT_RESULT: u8 = 4;

/// Network effect executor reported success.
pub const NETWORK_EFFECT_RESULT_STATUS_OK: u8 = 0;

/// Network effect executor reported failure.
pub const NETWORK_EFFECT_RESULT_STATUS_FAILED: u8 = 1;

/// Network effect asks the executor to send a packet to one peer.
pub const NETWORK_EFFECT_KIND_SEND_PACKET: u8 = 0;

/// Network effect asks the executor to mark an object known for a peer.
pub const NETWORK_EFFECT_KIND_MARK_PEER_KNOWN: u8 = 2;

/// Network effect asks the executor to request synchronization.
pub const NETWORK_EFFECT_KIND_REQUEST_SYNC: u8 = 3;

/// Network effect asks the executor to report peer behavior.
pub const NETWORK_EFFECT_KIND_REPORT_PEER: u8 = 4;

/// Network effect asks the executor to disconnect a peer.
pub const NETWORK_EFFECT_KIND_DISCONNECT_PEER: u8 = 5;

/// Network effect asks the executor to block peer-order dependent work.
pub const NETWORK_EFFECT_KIND_BLOCK_PEER_ORDER: u8 = 6;

/// Network effect asks the executor to drive PBFT progress.
pub const NETWORK_EFFECT_KIND_DRIVE_CONSENSUS_PROGRESS: u8 = 7;

/// Network effect asks the executor to publish one consensus object through its narrow application boundary.
pub const NETWORK_EFFECT_KIND_RECORD_CONSENSUS_OBJECT: u8 = 8;

/// Network effect asks tarcap to clear the target peer's syncing flag.
pub const NETWORK_EFFECT_KIND_CLEAR_PEER_SYNCING: u8 = 9;

/// Network sync effect requests PBFT chain synchronization.
pub const NETWORK_SYNC_KIND_PBFT_CHAIN: u8 = 0;

/// Network sync effect requests current-round PBFT next votes.
pub const NETWORK_SYNC_KIND_PBFT_NEXT_VOTES: u8 = 1;

pub(super) const ERROR_UNKNOWN_EFFECT_ID: &str = "NETWORK_EFFECT_RESULT_UNKNOWN_EFFECT_ID";

const ERROR_DUPLICATE_EFFECT_RESULT: &str = "NETWORK_EFFECT_RESULT_DUPLICATE_EFFECT_ID";

const ERROR_INVALID_RESULT_STATUS: &str = "NETWORK_EFFECT_RESULT_INVALID_STATUS";

pub(super) const ERROR_MISMATCHED_EFFECT_RESULT: &str = "NETWORK_EFFECT_RESULT_MISMATCHED_EFFECT";

/// Executor-visible network effect planned by Rust consensus.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkEffect {
    /// Stable effect id used to correlate executor result reports.
    pub effect_id: u64,
    /// Ingress payload id that caused this effect, when known.
    pub source_payload_id: u64,
    /// Tarcap version/lane that owns physical execution of this effect.
    pub transport_lane: u32,
    /// Stable effect kind.
    pub kind: u8,
    /// Target peer id when the effect applies to one peer.
    pub peer_id: [u8; 64],
    /// Packet kind for send/gossip effects.
    pub packet_kind: u32,
    /// Packet payload bytes for send/gossip effects.
    pub payload_bytes: Vec<u8>,
    /// Optional object kind for known-peer effects.
    pub object_kind: u8,
    /// Optional object hash for known-peer effects.
    pub object_hash: [u8; 32],
    /// Optional sync kind for sync-request effects.
    pub sync_kind: u8,
    /// Optional sync cursor, period, level, or block number.
    pub sync_start: u64,
    /// Optional report or disconnect reason code.
    pub reason_code: u8,
    /// Zero means independent. A failed dependency discards this effect.
    pub dependency_id: u64,
    /// Optional PBFT period for progress-driving effects.
    pub period: u64,
    /// Optional PBFT round for progress-driving effects.
    pub round: u64,
}

/// Identity retained until the executor acknowledges a drained effect.
#[derive(Debug)]
pub(super) struct OutstandingEffect {
    pub(super) source_payload_id: u64,
    pub(super) transport_lane: u32,
    kind: u8,
    peer_id: [u8; 64],
    packet_kind: u32,
    object_kind: u8,
    object_hash: [u8; 32],
}

impl From<&NetworkEffect> for OutstandingEffect {
    fn from(effect: &NetworkEffect) -> Self {
        Self {
            source_payload_id: effect.source_payload_id,
            transport_lane: effect.transport_lane,
            kind: effect.kind,
            peer_id: effect.peer_id,
            packet_kind: effect.packet_kind,
            object_kind: effect.object_kind,
            object_hash: effect.object_hash,
        }
    }
}

/// Ordered network effects returned to the network/tarcap executor.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NetworkEffectBatch {
    /// Stable batch status code.
    pub status: u8,
    /// Effects to execute in order.
    pub effects: Vec<NetworkEffect>,
    /// Whether matching work remains queued, including blocked effects.
    pub more_available: bool,
    /// Stable textual status for boundary logs and tests.
    pub error_code: String,
}

/// Result reported by the network/tarcap executor for one effect.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkEffectResult {
    /// Effect id from [`NetworkEffect`].
    pub effect_id: u64,
    /// Effect kind that the executor attempted.
    pub kind: u8,
    /// Target peer id used by the executor.
    pub peer_id: [u8; 64],
    /// Packet kind used by send/gossip effects.
    pub packet_kind: u32,
    /// Object kind used by known-object or record-object effects.
    pub object_kind: u8,
    /// Object hash used by known-object or record-object effects.
    pub object_hash: [u8; 32],
    /// Stable executor result status.
    pub status: u8,
    /// Optional diagnostic text for logging at the boundary.
    pub diagnostic: String,
    /// Whether verified-vote admission inserted the vote.
    pub admission_accepted: bool,
    /// Whether verified-vote admission found the vote already present.
    pub admission_already_present: bool,
    /// Whether verified-vote admission should mark this vote as known.
    pub admission_mark_vote_known: bool,
    /// Whether verified-vote admission allows vote gossip.
    pub admission_gossip_vote: bool,
    /// Whether verified-vote admission requested slashing reporting.
    pub admission_report_slashing: bool,
}

/// Acknowledgement returned after applying effect result reports.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetworkEffectAck {
    /// Stable acknowledgement status code.
    pub status: u8,
    /// Valid prefix length. A rejected batch applies no reports.
    pub accepted_results: u64,
    /// Reports marked failed anywhere in the submitted batch.
    pub failed_results: u64,
    /// Stable textual status for boundary logs and tests.
    pub error_code: String,
}

fn effect_result_matches_effect(result: &NetworkEffectResult, effect: &OutstandingEffect) -> bool {
    let identity_matches = result.kind == effect.kind
        && result.peer_id == effect.peer_id
        && result.packet_kind == effect.packet_kind
        && result.object_kind == effect.object_kind
        && result.object_hash == effect.object_hash;
    if !identity_matches {
        return false;
    }

    let has_admission_outcome = result.admission_accepted
        || result.admission_already_present
        || result.admission_mark_vote_known
        || result.admission_gossip_vote
        || result.admission_report_slashing;
    let is_vote_admission = effect.kind == NETWORK_EFFECT_KIND_RECORD_CONSENSUS_OBJECT
        && matches!(
            effect.object_kind,
            NETWORK_OBJECT_KIND_PBFT_VOTE | NETWORK_OBJECT_KIND_PILLAR_VOTE
        );
    if !is_vote_admission || result.status == NETWORK_EFFECT_RESULT_STATUS_FAILED {
        return !has_admission_outcome;
    }

    !(result.admission_accepted && result.admission_already_present)
        && (!result.admission_gossip_vote || result.admission_accepted)
        && (!result.admission_mark_vote_known
            || result.admission_accepted
            || result.admission_already_present)
}

impl ConsensusNetworkService {
    #[cfg(feature = "packet_pipeline_bench")]
    pub(crate) fn benchmark_effect_counts(&self) -> Result<(usize, usize)> {
        let api = self.lock_api()?;
        Ok((api.pending_effects.len(), api.outstanding_effects.len()))
    }

    /// Drains ready effects up to the native lane limit.
    pub fn drain_work(&self, transport_lane: u32, budget: u32) -> Result<NetworkEffectBatch> {
        Ok(self.lock_api()?.drain_work(transport_lane, budget))
    }

    /// Drains only dependency-ready effects correlated to one source payload.
    ///
    /// Leaves work for other sources and proposal leases in the same lane queued.
    pub fn drain_work_for_source(
        &self,
        transport_lane: u32,
        source_payload_id: u64,
        budget: u32,
    ) -> Result<NetworkEffectBatch> {
        Ok(self.lock_api()?.drain_work_matching(
            transport_lane,
            Some(source_payload_id),
            budget,
            false,
        ))
    }

    pub(crate) fn drain_relay_followups(
        &self,
        lane: u32,
        payload: u64,
        budget: u32,
    ) -> Result<NetworkEffectBatch> {
        Ok(self
            .lock_api()?
            .drain_work_filtered(lane, Some(payload), budget, false, |effect| {
                effect.kind == NETWORK_EFFECT_KIND_MARK_PEER_KNOWN && effect.dependency_id != 0
            }))
    }

    pub(crate) fn drain_proposal_egress(
        &self,
        lane: u32,
        payload: u64,
        budget: u32,
    ) -> Result<NetworkEffectBatch> {
        Ok(self
            .lock_api()?
            .drain_work_matching(lane, Some(payload), budget, true))
    }

    pub(crate) fn cancel_proposal_egress_effects(&self, lane: u32, payload: u64) -> Result<()> {
        let mut api = self.lock_api()?;
        let ids: Vec<_> = api
            .pending_effects
            .iter()
            .filter(|effect| {
                effect.transport_lane == lane
                    && effect.source_payload_id == payload
                    && api.proposal_egress_effects.contains(&effect.effect_id)
            })
            .map(|effect| effect.effect_id)
            .collect();
        api.cancel_pending_effects(&ids);
        Ok(())
    }

    /// Validates the whole batch before applying any result. On rejection,
    /// `accepted_results` counts the valid prefix. All effects remain outstanding.
    pub fn report_effect_results(
        &self,
        results: Vec<NetworkEffectResult>,
    ) -> Result<NetworkEffectAck> {
        Ok(self.lock_api()?.report_effect_results(results))
    }
}

impl ConsensusNetworkApi {
    /// Drains up to `budget` dependency-ready effects for one transport lane.
    ///
    /// Ready effects retain queue order, but an unresolved dependency may be
    /// overtaken by later independent work in the same lane. A zero budget is
    /// valid. `more_available` includes blocked work in this lane and excludes
    /// proposal egress, which has its own drain.
    #[must_use]
    pub fn drain_work(&mut self, transport_lane: u32, budget: u32) -> NetworkEffectBatch {
        self.drain_work_matching(transport_lane, None, budget, false)
    }

    pub(super) fn drain_work_matching(
        &mut self,
        transport_lane: u32,
        source_payload_id: Option<u64>,
        budget: u32,
        proposal_egress: bool,
    ) -> NetworkEffectBatch {
        self.drain_work_filtered(
            transport_lane,
            source_payload_id,
            budget,
            proposal_egress,
            |_| true,
        )
    }

    fn drain_work_filtered(
        &mut self,
        transport_lane: u32,
        source_payload_id: Option<u64>,
        budget: u32,
        proposal_egress: bool,
        selected: impl Fn(&NetworkEffect) -> bool,
    ) -> NetworkEffectBatch {
        let mut effects = Vec::new();
        let capped_budget = usize::try_from(budget)
            .unwrap_or(usize::MAX)
            .min(MAX_EFFECTS_PER_DRAIN);
        let mut retained = VecDeque::new();
        let queued_count = self.pending_effects.len();
        for _ in 0..queued_count {
            if effects.len() >= capped_budget {
                break;
            }
            let Some(effect) = self.pending_effects.pop_front() else {
                break;
            };
            if effect.transport_lane != transport_lane
                || source_payload_id.is_some_and(|source| effect.source_payload_id != source)
                || self.proposal_egress_effects.contains(&effect.effect_id) != proposal_egress
                || !selected(&effect)
            {
                retained.push_back(effect);
                continue;
            }
            if effect.dependency_id != 0 {
                match self.completed_dependency_status.get(&effect.dependency_id) {
                    Some(true) => {}
                    Some(false) => {
                        self.proposal_egress_effects.remove(&effect.effect_id);
                        continue;
                    }
                    None => {
                        retained.push_back(effect);
                        continue;
                    }
                }
            }
            self.outstanding_effects
                .insert(effect.effect_id, (&effect).into());
            self.proposal_egress_effects.remove(&effect.effect_id);
            effects.push(effect);
        }
        if !retained.is_empty() {
            retained.append(&mut self.pending_effects);
            self.pending_effects = retained;
        }
        self.prune_dependency_status();
        NetworkEffectBatch {
            status: NETWORK_EFFECT_BATCH_STATUS_OK,
            effects,
            more_available: self.pending_effects.iter().any(|effect| {
                effect.transport_lane == transport_lane
                    && source_payload_id.is_none_or(|source| effect.source_payload_id == source)
                    && self.proposal_egress_effects.contains(&effect.effect_id) == proposal_egress
                    && selected(effect)
            }),
            error_code: ERROR_NONE.to_owned(),
        }
    }

    /// Records network executor result reports.
    ///
    /// Accepted reports update dependency and admission state, then are
    /// discarded. Keeping a production result journal would let peers grow
    /// memory indefinitely by repeatedly requesting valid response bundles.
    pub fn report_effect_results(&mut self, results: Vec<NetworkEffectResult>) -> NetworkEffectAck {
        let mut accepted_results = 0u64;
        let mut seen = HashSet::new();
        let mut status = NETWORK_EFFECT_ACK_STATUS_ACCEPTED;
        let mut error_code = ERROR_NONE;
        let failed_results = results
            .iter()
            .filter(|result| result.status == NETWORK_EFFECT_RESULT_STATUS_FAILED)
            .count() as u64;

        for result in &results {
            if result.status != NETWORK_EFFECT_RESULT_STATUS_OK
                && result.status != NETWORK_EFFECT_RESULT_STATUS_FAILED
            {
                status = NETWORK_EFFECT_ACK_STATUS_INVALID_RESULT_STATUS;
                error_code = ERROR_INVALID_RESULT_STATUS;
                break;
            }
            if !seen.insert(result.effect_id) {
                status = NETWORK_EFFECT_ACK_STATUS_DUPLICATE_EFFECT_RESULT;
                error_code = ERROR_DUPLICATE_EFFECT_RESULT;
                break;
            }
            let Some(effect) = self.outstanding_effects.get(&result.effect_id) else {
                status = NETWORK_EFFECT_ACK_STATUS_UNKNOWN_EFFECT_ID;
                error_code = ERROR_UNKNOWN_EFFECT_ID;
                break;
            };
            if !effect_result_matches_effect(result, effect) {
                status = NETWORK_EFFECT_ACK_STATUS_MISMATCHED_EFFECT_RESULT;
                error_code = ERROR_MISMATCHED_EFFECT_RESULT;
                break;
            }
            accepted_results += 1;
        }

        if status == NETWORK_EFFECT_ACK_STATUS_ACCEPTED {
            for result in &results {
                let effect = self.outstanding_effects.remove(&result.effect_id);
                if let Some(effect) = effect.as_ref()
                    && effect.kind == NETWORK_EFFECT_KIND_RECORD_CONSENSUS_OBJECT
                    && effect.object_kind == NETWORK_OBJECT_KIND_PBFT_VOTE
                    && let Some(context) = self.pending_vote_admissions.remove(&result.effect_id)
                {
                    if result.status == NETWORK_EFFECT_RESULT_STATUS_OK {
                        let _ = self.enqueue_vote_admission_follow_ups(context, result);
                    } else if let Some(bundle) = context.bundle {
                        self.cancel_vote_bundle(bundle.bundle_id);
                    }
                }
                if let Some(effect) = effect.as_ref()
                    && effect.kind == NETWORK_EFFECT_KIND_RECORD_CONSENSUS_OBJECT
                    && effect.object_kind == NETWORK_OBJECT_KIND_PILLAR_VOTE
                    && let Some(context) = self
                        .pending_pillar_vote_admissions
                        .remove(&result.effect_id)
                    && result.status == NETWORK_EFFECT_RESULT_STATUS_OK
                {
                    self.enqueue_pillar_vote_admission_follow_ups(context, result);
                }
                self.completed_dependency_status.insert(
                    result.effect_id,
                    result.status == NETWORK_EFFECT_RESULT_STATUS_OK,
                );
            }
            self.prune_dependency_status();
        }

        NetworkEffectAck {
            status,
            accepted_results,
            failed_results,
            error_code: error_code.to_owned(),
        }
    }

    fn prune_dependency_status(&mut self) {
        if self.completed_dependency_status.is_empty() {
            return;
        }
        let dependencies: HashSet<_> = self
            .pending_effects
            .iter()
            .map(|effect| effect.dependency_id)
            .filter(|&id| id != 0)
            .collect();
        self.completed_dependency_status
            .retain(|id, _| dependencies.contains(id));
    }

    /// Removes exact undrained follow-up effects created by a failed composed operation.
    pub(super) fn cancel_effects(&mut self, effect_ids: &[u64]) {
        let ids = effect_ids.iter().copied().collect::<HashSet<_>>();
        self.pending_effects
            .retain(|effect| !ids.contains(&effect.effect_id));
    }

    /// Removes only the operation-owned transport effects identified by an
    /// application-root composition that failed before source-scoped drain.
    pub(super) fn cancel_pending_effects(&mut self, effect_ids: &[u64]) {
        let effect_ids = effect_ids.iter().copied().collect::<HashSet<_>>();
        self.pending_effects
            .retain(|effect| !effect_ids.contains(&effect.effect_id));
        self.proposal_egress_effects
            .retain(|effect_id| !effect_ids.contains(effect_id));
    }

    /// Assigns the effect ID used for dependencies and acknowledgements.
    pub fn enqueue_effect(&mut self, mut effect: NetworkEffect) -> u64 {
        let effect_id = self.next_effect_id;
        self.next_effect_id = self.next_effect_id.saturating_add(1);
        effect.effect_id = effect_id;
        self.pending_effects.push_back(effect);
        effect_id
    }
}
