//! Read-only preparation against a retained state root.

use super::*;

impl ConcreteStateWriter {
    /// Opens a read-only database and authenticates the historical root against a
    /// deterministic account path. The durable descriptor must match `committed`.
    pub(super) fn open_historical_read_only(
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
            phase_branches: None,
            transition_versions: None,
        };
        // Authenticate one deterministic path so an empty batch cannot return a
        // caller-injected root without resolving and checking its physical node.
        writer.verified_account(None, [0; 20])?;
        Ok(writer)
    }
}
