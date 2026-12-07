//! Collects vote stage CPU on the benchmark scheduler thread.

use rustaxa_pbft_voting::validation::{start_vote_recovery_count, take_vote_recovery_count};
use std::cell::Cell;

#[derive(Clone, Copy)]
pub(crate) enum VoteStage {
    DecodePacket,
    InspectIngress,
    DecodeSidecar,
    RouteIngress,
    TakeAdmission,
    InspectAdmission,
    SnapshotManager,
    ResolveThreshold,
    ReadThresholdStake,
    ValidateAdmission,
    ReadVoterStake,
    LoadVrfKey,
    CheckVrfProof,
    StrictVrfInvocations,
    StrictVrfCacheHits,
    ReadTotalStake,
    CalculateWeight,
    PublishAdmission,
    BuildAdmissionPayloads,
    PlanSlashing,
    PublishSidecar,
    QueueFollowUps,
    BuildReport,
    SignatureRecoveries,
}

impl VoteStage {
    const ALL: &'static [(Self, &'static str)] = &[
        (Self::DecodePacket, "decode_packet"),
        (Self::InspectIngress, "inspect_ingress"),
        (Self::DecodeSidecar, "decode_sidecar"),
        (Self::RouteIngress, "route_ingress"),
        (Self::TakeAdmission, "take_admission"),
        (Self::InspectAdmission, "inspect_admission"),
        (Self::SnapshotManager, "snapshot_manager"),
        (Self::ResolveThreshold, "resolve_threshold"),
        (Self::ReadThresholdStake, "read_threshold_stake"),
        (Self::ValidateAdmission, "validate_admission"),
        (Self::ReadVoterStake, "read_voter_stake"),
        (Self::LoadVrfKey, "load_vrf_key"),
        (Self::CheckVrfProof, "check_vrf_proof"),
        (Self::StrictVrfInvocations, "strict_vrf_invocations"),
        (Self::StrictVrfCacheHits, "strict_vrf_cache_hits"),
        (Self::ReadTotalStake, "read_total_stake"),
        (Self::CalculateWeight, "calculate_weight"),
        (Self::PublishAdmission, "publish_admission"),
        (Self::BuildAdmissionPayloads, "build_admission_payloads"),
        (Self::PlanSlashing, "plan_slashing"),
        (Self::PublishSidecar, "publish_sidecar"),
        (Self::QueueFollowUps, "queue_follow_ups"),
        (Self::BuildReport, "build_report"),
        (Self::SignatureRecoveries, "signature_recoveries"),
    ];
}

/// CPU cost and call count for one PBFT vote stage.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PbftVoteStageCost {
    pub calls: u64,
    pub samples: u64,
    pub cpu_ns: u64,
}

/// Aggregate vote stage costs from one scheduler thread.
#[derive(Debug, Default)]
pub struct PbftVoteAttribution([PbftVoteStageCost; VoteStage::ALL.len()]);

impl PbftVoteAttribution {
    /// Returns stage names and costs, including stages that did not run.
    ///
    /// Resolve threshold includes its threshold-stake lookup. Validate
    /// admission includes signer stake, VRF key and proof, total stake,
    /// and the final weight validation. Publish admission includes its payload
    /// construction and signature recovery. Do not add nested stage times.
    pub fn stages(&self) -> impl Iterator<Item = (&'static str, PbftVoteStageCost)> + '_ {
        VoteStage::ALL
            .iter()
            .map(|&(stage, name)| (name, self.0[stage as usize]))
    }
}

type CpuClock = fn() -> Option<u64>;
type StageCosts = [Cell<PbftVoteStageCost>; VoteStage::ALL.len()];

thread_local! {
    static IN_PACKET: Cell<bool> = const { Cell::new(false) };
    static CLOCK: Cell<Option<CpuClock>> = const { Cell::new(None) };
    static COSTS: StageCosts = const { [const { Cell::new(PbftVoteStageCost { calls: 0, samples: 0, cpu_ns: 0 }) }; VoteStage::ALL.len()] };
}

/// Resets attribution on the calling thread. The clock returns its CPU in ns.
pub fn reset_pbft_vote_attribution(clock: fn() -> Option<u64>) {
    let _ = take_pbft_vote_attribution();
    CLOCK.set(Some(clock));
}

/// Disables attribution and returns the calling thread's stage costs.
pub fn take_pbft_vote_attribution() -> PbftVoteAttribution {
    CLOCK.set(None);
    COSTS.with(|costs| PbftVoteAttribution(std::array::from_fn(|i| costs[i].take())))
}

pub(super) struct PacketAttribution {
    previous_in_packet: bool,
    count_recoveries: bool,
}

impl PacketAttribution {
    pub(super) fn begin() -> Self {
        let previous_in_packet = IN_PACKET.replace(true);
        let count_recoveries = !previous_in_packet && CLOCK.get().is_some();
        if count_recoveries {
            start_vote_recovery_count();
        }
        Self {
            previous_in_packet,
            count_recoveries,
        }
    }
}

impl Drop for PacketAttribution {
    fn drop(&mut self) {
        if self.count_recoveries {
            let calls = take_vote_recovery_count();
            COSTS.with(|costs| {
                let counter = &costs[VoteStage::SignatureRecoveries as usize];
                let mut cost = counter.get();
                cost.calls += calls;
                counter.set(cost);
            });
        }
        IN_PACKET.set(self.previous_in_packet);
    }
}

pub(crate) fn measure<T>(stage: VoteStage, operation: impl FnOnce() -> T) -> T {
    if !IN_PACKET.get() {
        return operation();
    }
    let Some(clock) = CLOCK.get() else {
        return operation();
    };
    let start = clock();
    let result = operation();
    let end = clock();
    COSTS.with(|costs| {
        let counter = &costs[stage as usize];
        let mut cost = counter.get();
        cost.calls += 1;
        if let (Some(start), Some(end)) = (start, end)
            && let Some(cpu_ns) = end.checked_sub(start)
        {
            cost.samples += 1;
            cost.cpu_ns += cpu_ns;
        }
        counter.set(cost);
    });
    result
}
