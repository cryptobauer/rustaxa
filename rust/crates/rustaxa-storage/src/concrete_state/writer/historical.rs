//! Read-only preparation against a retained state root.

use super::*;

/// One exact account result derived by historical read-only preparation.
///
/// The value is an in-memory summary of a changed account at the derived root.
/// It neither asserts persistence nor carries a writer, row plan, preparation
/// token, lifecycle approval, or publication authority.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HistoricalConcreteAccountChange {
    address: [u8; 20],
    value: ConcreteRead<ConcreteAccountRecord>,
}

impl HistoricalConcreteAccountChange {
    /// Returns the unhashed account address selected by the mutation batch.
    pub fn address(&self) -> [u8; 20] {
        self.address
    }

    /// Borrows the exact derived account result and physical RLP, if present.
    pub fn value(&self) -> &ConcreteRead<ConcreteAccountRecord> {
        &self.value
    }
}

/// Read-only result of deriving one period from a retained historical root.
///
/// The identity and account values describe an in-memory incremental-trie
/// calculation. Row count is diagnostic only. This type contains no rows,
/// writer identity, sequence, persistence method, or commit approval.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HistoricalConcretePreparationSummary {
    next: ConcreteStateIdentity,
    row_count: usize,
    changed_accounts: Vec<HistoricalConcreteAccountChange>,
}

impl HistoricalConcretePreparationSummary {
    /// Returns the identity derived from the historical root and supplied mutations.
    pub fn next_identity(&self) -> ConcreteStateIdentity {
        self.next
    }

    /// Returns the number of compatible rows calculated but never persisted.
    pub fn row_count(&self) -> usize {
        self.row_count
    }

    /// Borrows exact read summaries for accounts changed by the calculation.
    pub fn changed_accounts(&self) -> &[HistoricalConcreteAccountChange] {
        &self.changed_accounts
    }
}

/// Read-only incremental preparation over a retained historical state root.
///
/// Opening independently pins the durable current descriptor and an older
/// base identity. The database uses RocksDB's read-only API. Preparation reuses
/// the compatible incremental writer while keeping its prepared rows and token
/// private; only a root and changed-account summaries escape. Missing or corrupt
/// trie/value/code dependencies fail closed. Construction verifies one
/// deterministic account path against the base root, so even an empty mutation
/// batch cannot bless an arbitrary historical root; touched paths authenticate
/// their complete demanded closure. The caller must establish the historical
/// period/root binding from qualified application headers; this path check does
/// not prove that binding or retention of the entire trie.
///
/// This surface deliberately cannot persist or publish:
///
/// ```compile_fail
/// use rustaxa_storage::{HistoricalConcretePreparation, ConcreteStateMutationBatch};
/// use rustaxa_types::FinalChainBlockNumber;
///
/// fn cannot_publish(handle: &HistoricalConcretePreparation) {
///     let summary = handle
///         .prepare(FinalChainBlockNumber::new(1), ConcreteStateMutationBatch::default())
///         .unwrap();
///     handle.persist_contents(&summary).unwrap();
/// }
/// ```
pub struct HistoricalConcretePreparation {
    pub(super) writer: ConcreteStateWriter,
}

impl HistoricalConcretePreparation {
    /// Opens existing columns read-only and pins current and historical identities.
    /// No writable owner may be open for this path while this handle exists.
    ///
    /// `committed` must exactly equal the durable descriptor. `historical` may
    /// be older, but cannot be future; when periods match, roots must match.
    /// A deterministic account proof must authenticate against the historical root.
    pub fn open_read_only(
        path: impl AsRef<Path>,
        committed: ConcreteStateIdentity,
        historical: ConcreteStateIdentity,
    ) -> Result<Self, ConcreteReadError> {
        let path = path.as_ref();
        let db = open_existing_database(path, true)?;
        let observed = current_identity(&db)?;
        if committed.period.as_u64() > observed.period.as_u64() {
            return Err(ConcreteReadError::FuturePeriod {
                requested: committed.period,
                committed: observed.period,
            });
        }
        if committed != observed {
            return Err(ConcreteReadError::IdentityMismatch {
                expected: committed,
                observed,
            });
        }
        if historical.period.as_u64() > committed.period.as_u64() {
            return Err(ConcreteReadError::FuturePeriod {
                requested: historical.period,
                committed: committed.period,
            });
        }
        if historical.period == committed.period && historical.state_root != committed.state_root {
            return Err(ConcreteReadError::IdentityMismatch {
                expected: historical,
                observed: committed,
            });
        }
        let writer = ConcreteStateWriter {
            db: Arc::new(db),
            path: path.to_path_buf(),
            prior: historical,
            durable_prior: committed,
            writer_id: NEXT_WRITER_ID.fetch_add(1, Ordering::Relaxed),
            sequence: Cell::new(0),
            persisted_sequence: Cell::new(None),
        };
        // Authenticate one deterministic path so an empty batch cannot return a
        // caller-injected root without resolving and checking its physical node.
        writer.verify_prior_account([0; 20])?;
        Ok(Self { writer })
    }

    /// Returns the durable descriptor independently pinned when the handle opened.
    pub fn committed_identity(&self) -> ConcreteStateIdentity {
        self.writer.durable_prior
    }

    /// Returns the retained historical identity used as the preparation base.
    pub fn historical_identity(&self) -> ConcreteStateIdentity {
        self.writer.prior
    }

    /// Derives exactly the next historical period without mutating RocksDB.
    ///
    /// The next period must immediately follow the historical base. Account,
    /// storage, and code mutations retain normal writer validation. Returned
    /// account values and root have no durable or publication authority.
    pub fn prepare(
        &self,
        next_period: FinalChainBlockNumber,
        mutations: ConcreteStateMutationBatch,
    ) -> Result<HistoricalConcretePreparationSummary, ConcreteReadError> {
        let prepared = self.writer.prepare(next_period, mutations)?;
        Ok(HistoricalConcretePreparationSummary {
            next: prepared.next_identity(),
            row_count: prepared.row_count(),
            changed_accounts: prepared
                .changed_accounts()
                .iter()
                .map(|(address, value)| HistoricalConcreteAccountChange {
                    address: *address,
                    value: value.clone(),
                })
                .collect(),
        })
    }
}
