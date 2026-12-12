//! Defines the manager effects and their executor boundaries.

/// Numeric codes identify manager effects in action reports. Planners must never request
/// `Unknown`.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PbftManagerEffectKind {
    /// Drain synced period data from the PBFT sync queue.
    ProcessSyncedPbftBlocks,
    /// Decide and execute PBFT vote/reward/pillar rebroadcasts.
    BroadcastVotes,
    /// Try to push the current cert-voted PBFT block into the chain.
    TryPushCertVotesBlock,
    /// Check verified votes for a higher round.
    DetermineNewRound,
    /// Apply a planned manager cursor transition.
    ApplyManagerTransition,
    /// Sleep because the local node has no eligible wallet for the active phase.
    SleepIneligiblePollingInterval,
    /// Sleep until the next planned PBFT step.
    SleepUntilNextStep,
    /// Construct a new PBFT proposal candidate.
    ConstructProposal,
    /// Resolve and validate a proposed PBFT block.
    ValidateProposedBlock,
    /// Rank proposal votes and resolve the selected leader block.
    ResolveLeaderBlock,
    /// Generate a local PBFT vote from vote bytes.
    GenerateVote,
    /// Place an accepted vote in the local index.
    PlaceVote,
    /// Gossip a single vote or vote bundle through the network executor.
    GossipVote,
    /// Query FinalChain facts or wait for FinalChain progress.
    FinalChainFactOrWait,
    /// Query DAG ordering, block, weight, or cleanup facts.
    DagFactOrMutation,
    /// Query or mutate transaction manager finalization state.
    TransactionFactOrMutation,
    /// Validate, finalize, or post-process pillar chain data.
    PillarFactOrMutation,
    /// Apply PBFT finalization storage writes through storage.
    ApplyFinalizationStorage,
    /// Dispatch FinalChain finalization outside the PBFT manager runtime.
    FinalizeFinalChain,
    /// Apply dynamic-lambda live state.
    ApplyDynamicLambda,
    /// Update the live PBFT head.
    UpdatePbftChain,
    /// Advance the PBFT period.
    AdvancePeriod,
    /// Report a malicious or invalid sync peer through the network executor.
    ReportPeer,
    /// Clear cached sync, proposal or anchor data.
    ClearCompatibilityCache,
    /// Unknown effect code.
    Unknown,
}

impl PbftManagerEffectKind {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::ProcessSyncedPbftBlocks => 0,
            Self::BroadcastVotes => 1,
            Self::TryPushCertVotesBlock => 2,
            Self::DetermineNewRound => 3,
            Self::ApplyManagerTransition => 4,
            Self::SleepIneligiblePollingInterval => 5,
            Self::SleepUntilNextStep => 6,
            Self::ConstructProposal => 7,
            Self::ValidateProposedBlock => 8,
            Self::ResolveLeaderBlock => 9,
            Self::GenerateVote => 10,
            Self::PlaceVote => 11,
            Self::GossipVote => 12,
            Self::FinalChainFactOrWait => 13,
            Self::DagFactOrMutation => 14,
            Self::TransactionFactOrMutation => 15,
            Self::PillarFactOrMutation => 16,
            Self::ApplyFinalizationStorage => 17,
            Self::FinalizeFinalChain => 18,
            Self::ApplyDynamicLambda => 19,
            Self::UpdatePbftChain => 20,
            Self::AdvancePeriod => 21,
            Self::ReportPeer => 22,
            Self::ClearCompatibilityCache => 23,
            Self::Unknown => 254,
        }
    }

    pub const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::ProcessSyncedPbftBlocks,
            1 => Self::BroadcastVotes,
            2 => Self::TryPushCertVotesBlock,
            3 => Self::DetermineNewRound,
            4 => Self::ApplyManagerTransition,
            5 => Self::SleepIneligiblePollingInterval,
            6 => Self::SleepUntilNextStep,
            7 => Self::ConstructProposal,
            8 => Self::ValidateProposedBlock,
            9 => Self::ResolveLeaderBlock,
            10 => Self::GenerateVote,
            11 => Self::PlaceVote,
            12 => Self::GossipVote,
            13 => Self::FinalChainFactOrWait,
            14 => Self::DagFactOrMutation,
            15 => Self::TransactionFactOrMutation,
            16 => Self::PillarFactOrMutation,
            17 => Self::ApplyFinalizationStorage,
            18 => Self::FinalizeFinalChain,
            19 => Self::ApplyDynamicLambda,
            20 => Self::UpdatePbftChain,
            21 => Self::AdvancePeriod,
            22 => Self::ReportPeer,
            23 => Self::ClearCompatibilityCache,
            _ => Self::Unknown,
        }
    }

    /// Identifies effects that need transport, FinalChain access or a timer.
    pub const fn is_external_boundary(self) -> bool {
        matches!(
            self,
            Self::BroadcastVotes
                | Self::GossipVote
                | Self::FinalChainFactOrWait
                | Self::FinalizeFinalChain
                | Self::ReportPeer
                | Self::SleepIneligiblePollingInterval
                | Self::SleepUntilNextStep
        )
    }
}
