//! Read-only dashboard detail requests.

/// A validated, zero-based detail page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Page {
    /// Number of rows that precede this page.
    pub offset: usize,
    /// Maximum number of rows to return.
    pub limit: usize,
}

impl Page {
    /// Default rows per page.
    pub const DEFAULT_LIMIT: usize = 25;
    /// Maximum rows per page.
    pub const MAX_LIMIT: usize = 50;
    /// Maximum offset accepted from a client.
    pub const MAX_OFFSET: usize = 1_000_000;

    /// Validates work limits before a backend read.
    pub fn is_valid(self) -> bool {
        self.offset <= Self::MAX_OFFSET && (1..=Self::MAX_LIMIT).contains(&self.limit)
    }
}

/// Canonical object keys and their bounded projections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetailRequest {
    /// DAG block and its included transaction hashes.
    Dag { hash: [u8; 32], page: Page },
    /// Signed finalized PBFT block and optional observed proposal target.
    Period {
        period: u64,
        target: Option<[u8; 32]>,
    },
    /// DAG hashes in finalized schedule order.
    PeriodDag { period: u64, page: Page },
    /// EVM transactions in canonical execution order.
    Execution { period: u64, page: Page },
    /// Recorded votes for a matching finalized PBFT block.
    Certificate { period: u64, page: Page },
    /// Canonical transaction, receipt and log page.
    Transaction { hash: [u8; 32], page: Page },
    /// Comparison of canonical post-state for two adjacent periods.
    Balance { period: u64, address: [u8; 20] },
}

/// Availability of the requested chain evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetailStatus {
    /// The requested evidence is available.
    Available,
    /// The object is known or the period is ahead of finalization.
    Pending,
    /// No object matches the supplied key.
    Unknown,
    /// The required history has no usable record.
    Unavailable,
    /// The observed proposal differs from the canonical PBFT block.
    Mismatch,
    /// The stored object exceeds the detail workload limit.
    TooLarge,
    /// The chain owner cannot reserve a consistent read yet.
    Busy,
}

impl DetailStatus {
    /// Status label sent to the dashboard.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Pending => "pending",
            Self::Unknown => "unknown",
            Self::Unavailable => "unavailable",
            Self::Mismatch => "mismatch",
            Self::TooLarge => "too_large",
            Self::Busy => "busy",
        }
    }
}
