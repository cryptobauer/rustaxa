//! Pending markers, ordered phase preparation, and discard.

use super::*;

impl ConcreteStateLifecycle {
    /// Applies one settled observer phase to the latest unpublished prepared
    /// root and physical overlay. Storage operations run in supplied order.
    /// On failure the preceding phase remains current and readable.
    ///
    /// A durable execution marker must already be staged, and all phases remain
    /// in its single consecutive period. This method writes no database rows.
    pub fn apply_observer_phase(
        &mut self,
        delta: ConcreteObserverPhaseDelta,
    ) -> Result<ConcreteObserverPhaseOutput, ConcreteReadError> {
        self.ensure_usable()?;
        if self.legacy_prepared {
            return Err(corrupt(
                "ordered observer phases cannot follow cumulative preparation",
            ));
        }
        let marker = self
            .pending
            .as_ref()
            .ok_or_else(|| corrupt("concrete execution marker is not staged"))?;
        let next_period = FinalChainBlockNumber::new(marker.period);
        let prepared = self.writer.prepare_observer_phase(
            next_period,
            self.observer_prepared.as_ref(),
            delta,
        )?;
        let accounts = prepared
            .changed_accounts()
            .iter()
            .map(|(address, account)| ConcreteObserverAccountChange {
                address: *address,
                account: account.clone(),
            })
            .collect();
        let (writer_id, sequence) = prepared.token();
        let output = ConcreteObserverPhaseOutput {
            identity: prepared.next_identity(),
            accounts,
            writer_id,
            sequence,
        };
        self.observer_prepared = Some(prepared);
        Ok(output)
    }

    /// Borrows the fixed execution-only view selected by the latest phase
    /// output. Advancing or discarding the lifecycle requires mutable access,
    /// so the view cannot move while an execution journal borrows it.
    pub fn prepared_view<'a>(
        &'a self,
        output: &ConcreteObserverPhaseOutput,
    ) -> Result<PreparedConcreteView<'a>, ConcreteReadError> {
        self.ensure_usable()?;
        let prepared = self
            .observer_prepared
            .as_ref()
            .ok_or_else(|| corrupt("no ordered observer phase is prepared"))?;
        let (writer_id, sequence) = self.writer.prepared_token(prepared)?;
        if output.writer_id != writer_id
            || output.sequence != sequence
            || output.identity != prepared.next_identity()
        {
            return Err(corrupt("ordered observer phase output is stale or foreign"));
        }
        self.writer.prepared_view(prepared)
    }

    /// Durably stages exact canonical execution-marker bytes before execution.
    /// Repeating the same marker is idempotent; a different pending marker is
    /// rejected as ambiguous. A RocksDB write error poisons this handle because
    /// durability is uncertain; the caller must drop it and reopen for recovery.
    pub fn stage_execution(&mut self, marker_rlp: &[u8]) -> Result<(), ConcreteReadError> {
        self.ensure_usable()?;
        let marker = decode_concrete_execution_marker(marker_rlp).map_err(corrupt)?;
        validate_marker(&self.provenance, &marker)?;
        if let Some(pending) = &self.pending {
            if pending == &marker && self.pending_rlp == marker_rlp {
                return Ok(());
            }
            return Err(corrupt("a different concrete execution is already pending"));
        }
        let mut options = WriteOptions::default();
        options.set_sync(true);
        if let Err(error) = self
            .writer
            .db
            .put_opt(PENDING_KEY, marker_rlp, &options)
            .map_err(|e| diagnostic_io(e, "marker_write", "default", "pending_marker"))
        {
            self.poisoned = true;
            return Err(error);
        }
        self.pending = Some(marker);
        self.pending_rlp = marker_rlp.to_vec();
        Ok(())
    }

    /// Prepares compatible rows for one consecutive period without persisting
    /// them. Repeated calls may supply cumulative transaction mutations to
    /// obtain intermediate roots; only the latest preparation remains valid.
    pub fn prepare(
        &mut self,
        next_period: FinalChainBlockNumber,
        mutations: ConcreteStateMutationBatch,
    ) -> Result<PreparedConcreteState, ConcreteReadError> {
        self.ensure_usable()?;
        if self.pending.is_none() {
            return Err(corrupt("concrete execution marker is not staged"));
        }
        if self.observer_prepared.is_some() {
            return Err(corrupt(
                "cumulative preparation cannot follow ordered observer phases",
            ));
        }
        let prepared = self.writer.prepare(next_period, mutations)?;
        self.legacy_prepared = true;
        for (row, value) in &prepared.rows {
            if !matches!(row.column, "1" | "2" | "4") {
                continue;
            }
            match self.intermediate_content.insert(row.clone(), value.clone()) {
                Some(previous) if previous != *value => {
                    return Err(corrupt("intermediate content-addressed row conflicts"));
                }
                _ => {}
            }
        }
        Ok(prepared)
    }

    /// Returns an exact account from the latest prepared overlay or its
    /// authenticated prior fallback over the same database handle.
    pub fn prepared_account(
        &self,
        prepared: &PreparedConcreteState,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        self.ensure_usable()?;
        self.writer.prepared_account(prepared, address)
    }

    /// Deletes only the exact staged marker in a synchronous write. Prepared
    /// rows were memory-only and are invalidated. A RocksDB write error poisons
    /// this handle; the caller must drop it and reopen before another action.
    pub fn discard_execution(&mut self, marker_rlp: &[u8]) -> Result<(), ConcreteReadError> {
        self.ensure_usable()?;
        if self.pending.is_none() || self.pending_rlp != marker_rlp {
            return Err(corrupt(
                "concrete discard marker differs from pending bytes",
            ));
        }
        let mut options = WriteOptions::default();
        options.set_sync(true);
        self.writer.invalidate_preparations()?;
        if let Err(error) = self.writer.db.delete_opt(PENDING_KEY, &options).map_err(io) {
            self.poisoned = true;
            return Err(error);
        }
        self.pending = None;
        self.pending_rlp.clear();
        self.intermediate_content.clear();
        self.observer_prepared = None;
        self.legacy_prepared = false;
        Ok(())
    }
}
