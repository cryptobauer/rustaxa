//! Identity and outcomes for on-demand dashboard replay.

/// The canonical execution location claimed by a finalized receipt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReplayKey {
    /// FinalChain execution block hash.
    pub block_hash: [u8; 32],
    /// Canonical transaction hash.
    pub transaction_hash: [u8; 32],
    /// Zero-based execution index.
    pub index: u32,
}

/// The diagnostic requested by the operator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplayKind {
    /// Call and creation frames.
    Trace,
    /// Net state changes attributable to the transaction.
    State,
}

/// Whether the replay could produce authenticated diagnostic evidence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplayStatus {
    /// All requested facts are present.
    Complete,
    /// The replay completed and the response omits some observed facts.
    Truncated,
    /// Another replay is in progress or the chain is publishing.
    Busy,
    /// The replay reached its deadline or the requester cancelled it.
    Cancelled,
    /// The required history or canonical transaction is unavailable.
    Unavailable,
    /// The transaction or its prefix uses an unsupported execution path.
    Unsupported,
    /// A replay or integrity check failed.
    Failed,
}

impl ReplayStatus {
    /// Stable wire label used by the dashboard.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Truncated => "truncated",
            Self::Busy => "busy",
            Self::Cancelled => "cancelled",
            Self::Unavailable => "unavailable",
            Self::Unsupported => "unsupported",
            Self::Failed => "failed",
        }
    }
}
