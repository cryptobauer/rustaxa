//! Maintain sortition parameters across periods.

use super::*;

impl SortitionParamsManager {
    /// Creates a manager from config and typed persisted parameter changes.
    ///
    /// Callers should pass the latest changes in chronological order. If the
    /// list is empty, Rust inserts the same period-zero default used by legacy
    /// C++ startup and exposes it through `params_changes` so the C++ shim can
    /// persist it with normal storage/batch ownership.
    pub fn from_changes(
        mut config: SortitionConfig,
        mut params_changes: VecDeque<SortitionParamsChange>,
    ) -> Result<Self> {
        validate_sortition_config(config)?;
        if params_changes.is_empty() {
            params_changes.push_back(SortitionParamsChange::genesis_default(config));
        } else {
            let last = params_changes
                .back()
                .copied()
                .context("sortition params changes unexpectedly empty")?;
            config.params.vrf.threshold_upper = last.threshold_upper;
        }

        Ok(Self {
            config,
            dag_efficiencies: VecDeque::new(),
            ignored_efficiency_counter: 0,
            params_changes,
            storage: None,
        })
    }

    /// Creates a manager from config and persisted parameter-change RLP values.
    ///
    /// If storage has no history, a period-zero default change is inserted into
    /// memory and returned to the caller so it can be persisted by the bridge.
    /// If history is present, the current VRF threshold is restored from the
    /// latest persisted change. Malformed RLP returns an error and does not
    /// synthesize fallback state.
    pub fn from_persisted_rlp(
        config: SortitionConfig,
        changes_rlp: Vec<Vec<u8>>,
    ) -> Result<(Self, Option<SortitionParamsChange>)> {
        let mut params_changes = VecDeque::new();
        for change_rlp in changes_rlp {
            params_changes.push_back(SortitionParamsChange::from_rlp_bytes(&change_rlp)?);
        }
        let default_change = params_changes
            .is_empty()
            .then(|| SortitionParamsChange::genesis_default(config));
        Ok((Self::from_changes(config, params_changes)?, default_change))
    }

    /// Creates a production sortition manager from native Rust storage.
    ///
    /// Inputs:
    /// - `config` supplies genesis/runtime threshold tuning values.
    /// - `storage` is the authoritative `rustaxa-storage` handle shared by the
    ///   Rust consensus runtime.
    ///
    /// Outputs:
    /// - A manager whose live threshold state has been restored from persisted
    ///   sortition changes and finalized period data.
    /// - If storage has no change history, the period-zero default change is
    ///   persisted before the manager is returned.
    ///
    /// Invariants and edge behavior:
    /// - Persisted changes are loaded newest-limited but applied in
    ///   chronological order.
    /// - Finalized period replay starts after the newest loaded change and
    ///   stops at the first missing period-data row.
    /// - Malformed persisted RLP or impossible efficiency counters reject
    ///   startup instead of synthesizing fallback state.
    pub fn from_storage(config: SortitionConfig, storage: Arc<Storage>) -> Result<Self> {
        let changes_rlp = storage
            .metadata()
            .last_sortition_params_changes_rlp(usize::from(config.changes_count_for_average))
            .context("SORTITION_STORAGE_LOAD_CHANGES")?;
        let (mut manager, default_change) = Self::from_persisted_rlp(config, changes_rlp)
            .context("SORTITION_STORAGE_CREATE_RUNTIME")?;
        if let Some(default_change) = default_change {
            storage
                .metadata()
                .write_sortition_params_change(
                    default_change.period,
                    &default_change.to_rlp_bytes(),
                )
                .context("SORTITION_STORAGE_WRITE_DEFAULT_CHANGE")?;
        }

        let mut period = manager.replay_start_period()?;
        loop {
            let period_data = storage
                .period()
                .data_raw(period)
                .with_context(|| format!("SORTITION_STORAGE_PERIOD_DATA:{period}"))?;
            if period_data.is_empty() {
                break;
            }
            let counts = decode_period_efficiency_counts(&period_data)
                .with_context(|| format!("SORTITION_PERIOD_DATA_EFFICIENCY:{period}"))?;
            if counts.has_pivot {
                let dag_efficiency = calculate_dag_efficiency(
                    usize::try_from(counts.unique_transactions)
                        .context("SORTITION_REPLAY_UNIQUE_TRANSACTION_COUNT")?,
                    usize::try_from(counts.total_dag_transaction_refs)
                        .context("SORTITION_REPLAY_DAG_TRANSACTION_REF_COUNT")?,
                )?;
                manager.restore_finalized_period(Some(dag_efficiency))?;
            }
            let Some(next_period) = period.checked_add(1) else {
                break;
            };
            period = next_period;
        }

        manager.storage = Some(storage);
        Ok(manager)
    }

    /// Returns the first finalized period needed to restore adaptive sampling.
    ///
    /// The latest durable change must match the live change. Returns `None`
    /// when tuning is disabled or the durable change already covers the head.
    pub(crate) fn restart_replay_floor(&self, finalized_head: u64) -> Result<Option<u64>> {
        if self.config.changing_interval == 0 {
            return Ok(None);
        }
        let storage = self
            .storage
            .as_ref()
            .context("SORTITION_STORAGE_NOT_ATTACHED")?;
        let latest = storage
            .metadata()
            .last_sortition_params_changes_rlp(1)?
            .pop()
            .context("SORTITION_STORAGE_LATEST_CHANGE_MISSING")?;
        let durable = SortitionParamsChange::from_rlp_bytes(&latest)?;
        ensure!(
            self.params_changes.back() == Some(&durable) && durable.period <= finalized_head,
            "SORTITION_STORAGE_LATEST_CHANGE_MISMATCH"
        );
        let first = self.replay_start_period()?;
        Ok((first <= finalized_head).then_some(first))
    }

    fn replay_start_period(&self) -> Result<u64> {
        self.params_changes
            .back()
            .context("SORTITION_STORAGE_LATEST_CHANGE_MISSING")?
            .period
            .checked_add(1)
            .context("SORTITION_STORAGE_REPLAY_PERIOD_OVERFLOW")
    }

    /// Returns current config-backed sortition parameters.
    ///
    /// When `changing_interval == 0`, runtime tuning is disabled and genesis
    /// parameters are returned unchanged.
    pub fn current_params(&self) -> SortitionParams {
        self.config.params
    }

    /// Returns sortition parameters for a period using an optional persisted change.
    ///
    /// The caller supplies the latest change at-or-before the requested period
    /// when one exists in storage. Absence of a change leaves the current config
    /// threshold unchanged.
    pub fn params_for_period(
        &self,
        period_change: Option<SortitionParamsChange>,
    ) -> SortitionParams {
        if self.config.changing_interval == 0 {
            return self.config.params;
        }

        let mut params = self.config.params;
        if let Some(change) = period_change {
            params.vrf.threshold_upper = change.threshold_upper;
        }
        params
    }

    /// Returns sortition parameters for `period` using the attached Rust storage.
    ///
    /// This is the production lookup path for Rust-mode consensus. The manager
    /// reads the latest persisted parameter change at-or-before `period` from
    /// `rustaxa-storage`, decodes the C++-compatible RLP payload, and applies
    /// it to the current runtime configuration. Managers created without
    /// storage return `SORTITION_STORAGE_NOT_ATTACHED`.
    pub fn params_for_period_from_storage(&self, period: u64) -> Result<SortitionParams> {
        let storage = self
            .storage
            .as_ref()
            .context("SORTITION_STORAGE_NOT_ATTACHED")?;
        let change = storage
            .metadata()
            .params_change_for_period_rlp(period)
            .with_context(|| format!("SORTITION_STORAGE_CHANGE_FOR_PERIOD:{period}"))?
            .map(|rlp| SortitionParamsChange::from_rlp_bytes(&rlp))
            .transpose()
            .context("SORTITION_STORAGE_CHANGE_DECODE")?;
        Ok(self.params_for_period(change))
    }

    /// Records one finalized PBFT block efficiency sample.
    ///
    /// Blocks without a pivot DAG block pass `None` and do not affect runtime
    /// counters. For sampled non-empty blocks the method may return a new
    /// parameter change when `non_empty_pbft_chain_size` reaches the configured
    /// changing interval. The returned change has already been applied to the
    /// manager and should be persisted by the bridge.
    pub fn record_finalized_period(
        &mut self,
        period: u64,
        dag_efficiency: Option<u16>,
        non_empty_pbft_chain_size: u64,
    ) -> Result<Option<SortitionParamsChange>> {
        if self.config.changing_interval == 0 {
            return Ok(None);
        }

        let Some(dag_efficiency) = dag_efficiency else {
            return Ok(None);
        };

        if self.should_collect_efficiency() {
            self.dag_efficiencies.push_back(dag_efficiency);
            if non_empty_pbft_chain_size.is_multiple_of(u64::from(self.config.changing_interval)) {
                let params_change = self.calculate_change(period)?;
                self.params_changes.push_back(params_change);
                self.cleanup();
                self.ignored_efficiency_counter = 0;
                return Ok(Some(params_change));
            }
        } else {
            self.ignored_efficiency_counter += 1;
        }

        Ok(None)
    }

    /// Records one finalized PBFT block and persists any emitted change through native Rust storage.
    ///
    /// This is the Rust-mode compatibility path for legacy callers that still
    /// expose a C++ `Batch&` in their public API. The manager previews the
    /// transition, writes the emitted sortition parameter change through the
    /// attached `rustaxa-storage` handle, then commits the same transition to
    /// live runtime state. If the live transition diverges from the preview, an
    /// error is returned and the caller must treat the runtime as rejected.
    pub fn record_finalized_period_and_persist(
        &mut self,
        period: u64,
        dag_efficiency: Option<u16>,
        non_empty_pbft_chain_size: u64,
    ) -> Result<Option<SortitionParamsChange>> {
        let storage = self
            .storage
            .as_ref()
            .context("SORTITION_STORAGE_NOT_ATTACHED")?;
        let expected =
            self.preview_finalized_period(period, dag_efficiency, non_empty_pbft_chain_size)?;
        if let Some(change) = expected {
            storage
                .metadata()
                .write_sortition_params_change(change.period, &change.to_rlp_bytes())
                .context("SORTITION_STORAGE_WRITE_EMITTED_CHANGE")?;
        }

        let actual =
            self.record_finalized_period(period, dag_efficiency, non_empty_pbft_chain_size)?;
        ensure!(
            actual == expected,
            "SORTITION_STORAGE_PERSISTED_CHANGE_MISMATCH"
        );
        Ok(actual)
    }

    /// Previews one finalized PBFT block efficiency sample without mutating runtime state.
    ///
    /// Inputs and outputs match `record_finalized_period`, but all counter,
    /// threshold, and parameter-change mutations are applied only to a cloned
    /// runtime. PBFT finalization uses this to build the durable storage stage
    /// before committing live sortition state after the primary batch succeeds.
    pub fn preview_finalized_period(
        &self,
        period: u64,
        dag_efficiency: Option<u16>,
        non_empty_pbft_chain_size: u64,
    ) -> Result<Option<SortitionParamsChange>> {
        let mut preview = self.clone();
        preview.record_finalized_period(period, dag_efficiency, non_empty_pbft_chain_size)
    }

    /// Restores one already-finalized non-empty PBFT block into the current efficiency window.
    ///
    /// Recovery never emits parameter changes because persisted changes are
    /// loaded before replay. It only rebuilds the in-memory efficiency window
    /// and ignored sample counter for periods after the latest stored change.
    pub fn restore_finalized_period(&mut self, dag_efficiency: Option<u16>) -> Result<()> {
        if self.config.changing_interval == 0 {
            return Ok(());
        }

        let Some(dag_efficiency) = dag_efficiency else {
            return Ok(());
        };

        if self.should_collect_efficiency() {
            self.dag_efficiencies.push_back(dag_efficiency);
        } else {
            self.ignored_efficiency_counter += 1;
        }
        Ok(())
    }

    /// Returns the arithmetic mean of currently collected DAG efficiencies.
    ///
    /// Errors when no efficiencies are available, matching the C++ invariant
    /// that callers only query this after at least one sampled non-empty block.
    pub fn average_dag_efficiency(&self) -> Result<u16> {
        ensure!(
            !self.dag_efficiencies.is_empty(),
            "dag_efficiencies must not be empty"
        );
        let total: u32 = self
            .dag_efficiencies
            .iter()
            .map(|value| u32::from(*value))
            .sum();
        Ok((total / self.dag_efficiencies.len() as u32) as u16)
    }

    /// Returns cached parameter changes in chronological order.
    pub fn params_changes(&self) -> &VecDeque<SortitionParamsChange> {
        &self.params_changes
    }

    fn calculate_change(&mut self, period: u64) -> Result<SortitionParamsChange> {
        let average_dag_efficiency = self.average_dag_efficiency()?;
        let last_threshold_upper = self
            .params_changes
            .back()
            .context("params_changes must not be empty")?
            .threshold_upper;
        let new_upper_range = get_new_upper_range(
            average_dag_efficiency,
            last_threshold_upper,
            self.params_changes.make_contiguous(),
            self.config.tuning_config(),
        )?;
        let threshold_upper = clamp_threshold_upper(new_upper_range, self.config.tuning_config());

        self.config.params.vrf.threshold_upper = threshold_upper;

        Ok(SortitionParamsChange {
            period,
            interval_efficiency: average_dag_efficiency,
            threshold_upper,
        })
    }

    fn should_collect_efficiency(&self) -> bool {
        let ignored_limit =
            i32::from(self.config.changing_interval) - i32::from(self.config.computation_interval);
        self.ignored_efficiency_counter as i32 >= ignored_limit
    }

    fn cleanup(&mut self) {
        self.dag_efficiencies.clear();
        while self.params_changes.len() > usize::from(self.config.changes_count_for_average) {
            self.params_changes.pop_front();
        }
    }
}
