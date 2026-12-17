//! Read-only and borrowed execution probes backed by staged rows.

use super::*;

/// Read-only, ordered execution preparation over one retained prior state.
///
/// No writable owner may be open for this path while this handle exists.
/// The caller must bind the historical identity to qualified application headers
/// and concrete owner provenance. Active candidate execution requires the exact
/// predecessor, with `historical == committed`; opening an older root does not
/// provide that authority. The initial path check does not prove full retention.
/// No prepared rows, writer, lifecycle token or publication capability escapes.
///
/// ```compile_fail
/// use rustaxa_storage::{ConcreteExecutionProbe, PreparedConcreteState};
/// fn cannot_persist(probe: &ConcreteExecutionProbe, prepared: &PreparedConcreteState) {
///     probe.persist_contents(prepared);
/// }
/// ```
/// ```compile_fail
/// use rustaxa_storage::{ConcreteCommitApproval, ConcreteExecutionProbe};
/// fn cannot_approve(probe: &ConcreteExecutionProbe) -> ConcreteCommitApproval {
///     probe.commit_approval()
/// }
/// ```
/// ```compile_fail
/// use rustaxa_storage::{ConcreteExecutionProbe, PreparedConcreteState};
/// fn cannot_extract(probe: ConcreteExecutionProbe) -> PreparedConcreteState {
///     probe.prepared.unwrap()
/// }
/// ```
/// ```compile_fail
/// use rustaxa_storage::ConcreteExecutionProbe;
/// use rustaxa_types::concrete_state::ConcreteStateRead;
/// fn committed(_: &impl ConcreteStateRead) {}
/// fn cannot_query_committed(probe: &ConcreteExecutionProbe) {
///     committed(probe);
/// }
/// ```
pub struct ConcreteExecutionProbe {
    writer: ConcreteStateWriter,
    prepared: Option<PreparedConcreteState>,
    next_period: FinalChainBlockNumber,
}

/// Memory-only execution over a clean lifecycle's existing database handle.
/// The owner stays borrowed until the probe and its views are no longer used.
/// This capability does not authenticate native state or grant vote authority.
///
/// ```compile_fail
/// use rustaxa_storage::ConcreteStateLifecycle;
/// fn cannot_stage(owner: &mut ConcreteStateLifecycle) {
///     let probe = owner.borrow_execution_probe().unwrap();
///     owner.stage_execution(&[]).unwrap();
///     let _ = probe.current_view();
/// }
/// ```
/// ```compile_fail
/// use rustaxa_storage::ConcreteStateLifecycle;
/// fn cannot_discard(owner: &mut ConcreteStateLifecycle) {
///     let probe = owner.borrow_execution_probe().unwrap();
///     owner.discard_execution(&[]).unwrap();
///     let _ = probe.current_view();
/// }
/// ```
/// ```compile_fail
/// use rustaxa_storage::{ConcreteStateLifecycle, ConcreteCommitApproval, PreparedConcreteState};
/// fn cannot_commit(owner: ConcreteStateLifecycle, state: PreparedConcreteState, approval: ConcreteCommitApproval) {
///     let probe = owner.borrow_execution_probe().unwrap();
///     owner.commit_approved(state, approval).unwrap();
///     let _ = probe.current_view();
/// }
/// ```
/// ```compile_fail
/// use rustaxa_storage::{ConcreteStateLifecycle, BorrowedConcreteExecutionProbe};
/// fn cannot_escape(owner: ConcreteStateLifecycle) -> BorrowedConcreteExecutionProbe<'static> {
///     owner.borrow_execution_probe().unwrap()
/// }
/// ```
/// ```compile_fail
/// use rustaxa_storage::BorrowedConcreteExecutionProbe;
/// fn cannot_extract(probe: BorrowedConcreteExecutionProbe<'_>) { let _ = probe.probe; }
/// ```
/// ```compile_fail
/// use rustaxa_storage::BorrowedConcreteExecutionProbe;
/// fn cannot_publish(probe: BorrowedConcreteExecutionProbe<'_>) { probe.persist_contents(); }
/// ```
/// ```compile_fail
/// use rustaxa_storage::{BorrowedConcreteExecutionProbe, ConcreteStateWriter};
/// fn cannot_construct(writer: &ConcreteStateWriter) {
///     let _ = BorrowedConcreteExecutionProbe::from_owner(writer);
/// }
/// ```
/// ```compile_fail
/// use rustaxa_storage::{BorrowedConcreteExecutionProbe, ConcreteObserverPhaseDelta};
/// fn cannot_advance(probe: &mut BorrowedConcreteExecutionProbe<'_>) {
///     let view = probe.current_view().unwrap();
///     probe.prepare_observer_phase(ConcreteObserverPhaseDelta::default()).unwrap();
///     let _ = view.verify_storage_path([0; 20], rustaxa_types::concrete_state::ConcreteStorageKey([0; 32]));
/// }
/// ```
/// ```compile_fail
/// use rustaxa_storage::{BorrowedConcreteExecutionProbe, ConcreteExecutionProbeView};
/// fn cannot_keep_view(probe: BorrowedConcreteExecutionProbe<'_>) -> ConcreteExecutionProbeView<'static> {
///     probe.current_view().unwrap()
/// }
/// ```
/// ```compile_fail
/// use rustaxa_storage::BorrowedConcreteExecutionProbe;
/// use rustaxa_types::concrete_state::ConcreteStateRead;
/// fn committed(_: &impl ConcreteStateRead) {}
/// fn cannot_read_committed(probe: &BorrowedConcreteExecutionProbe<'_>) { committed(probe); }
/// ```
/// ```compile_fail
/// use rustaxa_storage::BorrowedConcreteExecutionProbe;
/// use rustaxa_types::concrete_state::ConcreteStateRead;
/// fn committed(_: &impl ConcreteStateRead) {}
/// fn cannot_read_committed(probe: &BorrowedConcreteExecutionProbe<'_>) {
///     committed(&probe.current_view().unwrap());
/// }
/// ```
pub struct BorrowedConcreteExecutionProbe<'owner> {
    probe: ConcreteExecutionProbe,
    _owner: &'owner ConcreteStateWriter,
}

impl<'owner> BorrowedConcreteExecutionProbe<'owner> {
    pub(in crate::concrete_state) fn from_owner(
        owner: &'owner ConcreteStateWriter,
    ) -> Result<Self, ConcreteReadError> {
        if owner.prior != owner.durable_prior
            || current_identity(&owner.db)? != owner.durable_prior
            || owner.persisted_sequence.get().is_some()
        {
            return Err(corrupt("execution probe owner is not clean and committed"));
        }
        let next_period = owner
            .prior
            .period
            .checked_next()
            .ok_or_else(|| corrupt("execution probe prior period overflow"))?;
        Ok(Self {
            probe: ConcreteExecutionProbe {
                writer: ConcreteStateWriter {
                    db: Arc::clone(&owner.db),
                    path: owner.path.clone(),
                    prior: owner.prior,
                    durable_prior: owner.durable_prior,
                    writer_id: NEXT_WRITER_ID.fetch_add(1, Ordering::Relaxed),
                    sequence: Cell::new(0),
                    persisted_sequence: Cell::new(None),
                    phase_branches: None,
                    transition_versions: None,
                },
                prepared: None,
                next_period,
            },
            _owner: owner,
        })
    }

    /// Returns the owner's pinned durable descriptor.
    pub fn committed_identity(&self) -> ConcreteStateIdentity {
        self.probe.committed_identity()
    }

    /// Returns the current committed prior used for every prepared phase.
    pub fn historical_identity(&self) -> ConcreteStateIdentity {
        self.probe.historical_identity()
    }

    /// Applies one ordered phase in private memory; errors retain the prior phase.
    pub fn prepare_observer_phase(
        &mut self,
        delta: ConcreteObserverPhaseDelta,
    ) -> Result<(), ConcreteReadError> {
        self.probe.prepare_observer_phase(delta)
    }

    /// Borrows the current execution view without publication authority.
    pub fn current_view(&self) -> Result<ConcreteExecutionProbeView<'_>, ConcreteReadError> {
        self.probe.current_view()
    }
}

/// Borrowed execution-only view of the exact prior or current prepared phase.
///
/// ```compile_fail
/// use rustaxa_storage::{ConcreteExecutionProbe, ConcreteObserverPhaseDelta};
/// use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
/// fn cannot_advance(probe: &mut ConcreteExecutionProbe) {
///     let view = probe.current_view().unwrap();
///     probe.prepare_observer_phase(ConcreteObserverPhaseDelta::default()).unwrap();
///     let _ = view.identity();
/// }
/// ```
/// ```compile_fail
/// use rustaxa_storage::ConcreteExecutionProbe;
/// use rustaxa_types::concrete_state::ConcreteStateRead;
/// fn committed(_: &impl ConcreteStateRead) {}
/// fn cannot_query_committed(probe: &ConcreteExecutionProbe) {
///     committed(&probe.current_view().unwrap());
/// }
/// ```
pub struct ConcreteExecutionProbeView<'a> {
    pub(super) imported: bool,
    pub(super) writer: &'a ConcreteStateWriter,
    pub(super) prepared: Option<&'a PreparedConcreteState>,
}

impl ConcreteExecutionProbeView<'_> {
    /// Projects rows in input order and reports reused branch checks.
    pub fn project_accounts<T>(
        &self,
        addresses: impl IntoIterator<Item = [u8; 20]>,
        project: impl Fn([u8; 20], ConcreteRead<ConcreteAccountRecord>) -> T,
    ) -> Result<(Vec<T>, u64), ConcreteReadError> {
        let branches = ProjectionBranches::default();
        let rows = addresses
            .into_iter()
            .map(|address| {
                let read = match self.prepared {
                    Some(prepared) => {
                        self.writer.validate_prepared(prepared)?;
                        self.writer.verified_account_with_branches(
                            Some(prepared),
                            address,
                            Some(&branches),
                        )
                    }
                    None => ConcreteStateRead::account(self.writer, address),
                }?;
                Ok(project(address, read))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok((rows, branches.hits()))
    }
}

impl ConcreteExecutionProbe {
    /// Opens existing state read-only with exact current and historical checks.
    /// Missing/corrupt root dependencies and a period overflow fail closed.
    pub fn open_read_only(
        path: impl AsRef<Path>,
        committed: ConcreteStateIdentity,
        historical: ConcreteStateIdentity,
    ) -> Result<Self, ConcreteReadError> {
        let next_period = historical
            .period
            .checked_next()
            .ok_or_else(|| corrupt("execution probe prior period overflow"))?;
        let writer = ConcreteStateWriter::open_historical_read_only(path, committed, historical)?;
        Ok(Self {
            writer,
            prepared: None,
            next_period,
        })
    }

    #[cfg(feature = "production_integration_test")]
    pub fn imported_replay_view(
        &self,
    ) -> Result<ConcreteExecutionProbeView<'_>, ConcreteReadError> {
        let mut view = self.current_view()?;
        view.imported = true;
        Ok(view)
    }

    /// Returns the exact durable identity pinned at open.
    pub fn committed_identity(&self) -> ConcreteStateIdentity {
        self.writer.durable_prior
    }

    /// Returns the retained prior identity used by every phase.
    pub fn historical_identity(&self) -> ConcreteStateIdentity {
        self.writer.prior
    }

    /// Applies one settled phase in supplied order, entirely in memory.
    /// On error, the previous phase remains usable. Repeated slot operations
    /// are not reduced to a final-value map before trie preparation.
    pub fn prepare_observer_phase(
        &mut self,
        delta: ConcreteObserverPhaseDelta,
    ) -> Result<(), ConcreteReadError> {
        let next =
            self.writer
                .prepare_observer_phase(self.next_period, self.prepared.as_mut(), delta)?;
        self.prepared = Some(next);
        Ok(())
    }

    /// Borrows the exact current phase without committed-query authority.
    pub fn current_view(&self) -> Result<ConcreteExecutionProbeView<'_>, ConcreteReadError> {
        match self.prepared.as_ref() {
            Some(prepared) => self.writer.validate_prepared(prepared)?,
            None if current_identity(&self.writer.db)? != self.writer.durable_prior => {
                return Err(corrupt("execution probe descriptor changed after open"));
            }
            None => {}
        }
        Ok(ConcreteExecutionProbeView {
            imported: false,
            writer: &self.writer,
            prepared: self.prepared.as_ref(),
        })
    }
}

impl ConcreteExecutionProbeView<'_> {
    /// Authenticates logical membership separately from raw physical history.
    /// Nonmembership does not supply a missing raw row or imply a zero value.
    pub fn verify_storage_path(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteStoragePath, ConcreteReadError> {
        match self.prepared {
            Some(prepared) => self
                .writer
                .prepared_view(prepared)?
                .verify_storage_path(address, key),
            None => self.writer.verify_prior_storage_path(address, key),
        }
    }
}

impl rustaxa_types::concrete_state::execution::ConcreteExecutionRead
    for ConcreteExecutionProbeView<'_>
{
    fn identity(&self) -> ConcreteStateIdentity {
        self.prepared
            .map_or(self.writer.prior, |prepared| prepared.next)
    }

    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        match self.prepared {
            Some(prepared) => self.writer.prepared_account(prepared, address),
            None => ConcreteStateRead::account(self.writer, address),
        }
    }

    fn storage(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        match self.prepared {
            Some(prepared) => self.writer.prepared_storage(prepared, address, key),
            None => ConcreteStateRead::storage(self.writer, address, key),
        }
    }

    fn native_storage(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        if !self.imported {
            // Keep physical rows, including orphans. Prove absence when the version is missing.
            return self.ordinary_storage(address, key);
        }
        self.verify_storage_path(address, key)?
            .native_value(self.identity(), self.storage(address, key))
    }

    fn overlay_predecessor_storage(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<(bool, ConcreteRead<Vec<u8>>), ConcreteReadError> {
        match self.verify_storage_path(address, key)? {
            ConcreteStoragePath::Member(value) => Ok((true, ConcreteRead::Present(value))),
            ConcreteStoragePath::NonMember => match self.storage(address, key) {
                Err(ConcreteReadError::HistoryUnavailable(identity))
                    if identity == self.identity() =>
                {
                    Ok((false, ConcreteRead::Absent))
                }
                result => result.map(|value| (false, value)),
            },
        }
    }

    fn requires_native_storage_membership(&self) -> bool {
        self.imported
    }

    fn ordinary_storage_remaining(
        &self,
        address: [u8; 20],
        deleted: &[ConcreteStorageKey],
    ) -> Result<bool, ConcreteReadError> {
        if self.prepared.is_some() {
            return Err(corrupt("storage deletion requires the durable predecessor"));
        }
        self.writer.prior_storage_remaining(address, deleted)
    }

    fn ordinary_storage(
        &self,
        address: [u8; 20],
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        match self.storage(address, key) {
            Err(error @ ConcreteReadError::HistoryUnavailable(identity))
                if identity == self.identity() =>
            {
                match self.verify_storage_path(address, key)? {
                    ConcreteStoragePath::NonMember => Ok(ConcreteRead::Absent),
                    ConcreteStoragePath::Member(_) => Err(error),
                }
            }
            result => result,
        }
    }

    fn code(&self, code_hash: [u8; 32]) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        match self.prepared {
            Some(prepared) => self.writer.prepared_code(prepared, code_hash),
            None => ConcreteStateRead::code(self.writer, code_hash),
        }
    }
}
