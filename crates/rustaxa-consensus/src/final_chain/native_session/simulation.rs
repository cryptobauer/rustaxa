//! Open disposable native calls against exact retained or measured trace state.

use super::*;

impl FinalChain {
    pub(super) fn legacy_slashing_account_present(
        &self,
        period: FinalChainBlockNumber,
    ) -> std::result::Result<bool, FinalChainNativeSessionError> {
        Ok(self
            .account_at_block(period, SLASHING_CONTRACT_ADDRESS)
            .map_err(custody::map_kernel_error)?
            .is_some())
    }

    pub(super) fn normalize_disposable_slashing_snapshot(
        period: FinalChainBlockNumber,
        snapshot: &mut DposSnapshot,
        account_present: &impl Fn(
            FinalChainBlockNumber,
        ) -> std::result::Result<bool, FinalChainNativeSessionError>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        if snapshot.slashing_jail_blocks.is_empty()
            && snapshot.slashing_jailed_validators.is_empty()
            && snapshot.slashing_double_voting_proofs.is_empty()
        {
            return Ok(());
        }
        // A fresh Go reader cannot see cached slots of an absent account.
        if !account_present(period)? {
            snapshot.slashing_jail_blocks.clear();
            snapshot.slashing_jailed_validators.clear();
            snapshot.slashing_double_voting_proofs.clear();
        }
        Ok(())
    }

    /// Opens one disposable trace for the Magnolia or current-profile layout.
    /// Prefix and targets share native writes and per-reader Go byte caches.
    /// No rewards, persistence, or publication capability escapes this wrapper.
    pub fn begin_native_trace(
        &self,
        reader_period: FinalChainBlockNumber,
        execution_period: FinalChainBlockNumber,
    ) -> std::result::Result<FinalChainNativeSimulation<'_>, FinalChainNativeSessionError> {
        self.begin_native_trace_with_slashing_accounts(reader_period, execution_period, |period| {
            self.legacy_slashing_account_present(period)
        })
    }

    pub(crate) fn begin_native_trace_with_slashing_accounts(
        &self,
        reader_period: FinalChainBlockNumber,
        execution_period: FinalChainBlockNumber,
        account_present: impl Fn(
            FinalChainBlockNumber,
        ) -> std::result::Result<bool, FinalChainNativeSessionError>,
    ) -> std::result::Result<FinalChainNativeSimulation<'_>, FinalChainNativeSessionError> {
        if reader_period.as_u64() != execution_period.as_u64().saturating_sub(1) {
            return Err(FinalChainNativeSessionError::PeriodMismatch);
        }
        let head = self
            .last_block_number_typed()
            .map_err(custody::map_kernel_error)?;
        if reader_period > head {
            return Err(FinalChainNativeSessionError::HistoricalPeriodNotFinalized {
                requested: reader_period,
                finalized_head: head,
            });
        }
        let mut snapshot = self
            .dpos_snapshot_at_finalized_block(reader_period)
            .map_err(custody::map_kernel_error)?;
        Self::normalize_disposable_slashing_snapshot(
            reader_period,
            &mut snapshot,
            &account_present,
        )?;
        if execution_period != reader_period {
            self.advance_reward_reference_graph_block(&mut snapshot, execution_period)
                .map_err(custody::map_kernel_error)?;
        }
        self.native_session_from_state(
            None,
            execution_period,
            snapshot,
            NativeSessionOrigin::CurrentHistoricalTrace,
        )
        .map(|session| {
            #[cfg(feature = "synthetic-fixtures")]
            let session = {
                let mut session = session;
                session.synthetic_origins.insert(
                    0,
                    SyntheticNativeOrigin {
                        role: "trace_advance",
                        period: execution_period,
                    },
                );
                session.synthetic_origins.insert(
                    0,
                    SyntheticNativeOrigin {
                        role: "trace_parent_historical",
                        period: reader_period,
                    },
                );
                session
            };
            FinalChainNativeSimulation { session }
        })
    }
    /// Begins an unpublished native session over one exact finalized state.
    ///
    /// Unlike the pending-period constructors, this does not advance the reward
    /// reference graph. Current-state queries and mutations start from the
    /// requested finalized DPoS snapshot. Eligibility queries use an immutable
    /// snapshot selected at `period - delegation_delay`, matching the public Go
    /// dry runner rather than its trace runner's live-block reader. The returned
    /// session has no persistence or publication capability and remains unbound
    /// to terminal rewards.
    pub fn begin_native_simulation(
        &self,
        period: FinalChainBlockNumber,
    ) -> std::result::Result<FinalChainNativeSimulation<'_>, FinalChainNativeSessionError> {
        self.begin_native_simulation_with_slashing_accounts(period, |period| {
            self.legacy_slashing_account_present(period)
        })
    }

    pub(crate) fn begin_native_simulation_with_slashing_accounts(
        &self,
        period: FinalChainBlockNumber,
        account_present: impl Fn(
            FinalChainBlockNumber,
        ) -> std::result::Result<bool, FinalChainNativeSessionError>,
    ) -> std::result::Result<FinalChainNativeSimulation<'_>, FinalChainNativeSessionError> {
        let finalized_head = self
            .last_block_number_typed()
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        if period > finalized_head {
            return Err(FinalChainNativeSessionError::HistoricalPeriodNotFinalized {
                requested: period,
                finalized_head,
            });
        }
        let mut dpos_state = self
            .dpos_snapshot_at_finalized_block(period)
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        Self::normalize_disposable_slashing_snapshot(period, &mut dpos_state, &account_present)?;
        let mut session = self.native_session_from_state(
            None,
            period,
            dpos_state,
            NativeSessionOrigin::HistoricalSimulation,
        )?;
        Self::normalize_disposable_slashing_snapshot(
            session.eligibility_period,
            &mut session.eligibility_state,
            &account_present,
        )?;
        #[cfg(feature = "synthetic-fixtures")]
        session.synthetic_origins.insert(
            0,
            SyntheticNativeOrigin {
                role: "simulation_historical",
                period,
            },
        );
        Ok(FinalChainNativeSimulation { session })
    }

    /// Fixture-only private view after an empty block's BeginBlock and before
    /// distribution. The caller authenticates its empty transaction/raw-write
    /// prefix against the independently computed concrete parent. This view
    /// has no publication binding and cannot be used as a committed reader.
    #[cfg(feature = "synthetic-fixtures")]
    pub fn begin_synthetic_empty_pre_reward_simulation(
        &self,
        parent: FinalChainBlockNumber,
        period: FinalChainBlockNumber,
        expected_slots: &BTreeMap<([u8; 20], [u8; 32]), Vec<u8>>,
    ) -> std::result::Result<FinalChainNativeSimulation<'_>, FinalChainNativeSessionError> {
        if parent.checked_next() != Some(period)
            || ![25_706_900, 25_707_000].contains(&period.as_u64())
        {
            return Err(FinalChainNativeSessionError::PeriodMismatch);
        }
        if !self.cacti_active(period) || !self.aspen_part_two_active(period) {
            return Err(FinalChainNativeSessionError::CustodyScopeUnsupported);
        }
        let head = self
            .last_block_number_typed()
            .map_err(custody::map_kernel_error)?;
        if parent > head {
            return Err(FinalChainNativeSessionError::HistoricalPeriodNotFinalized {
                requested: parent,
                finalized_head: head,
            });
        }
        let mut snapshot = self
            .dpos_snapshot_at_finalized_block(parent)
            .map_err(custody::map_kernel_error)?;
        let before = canonical_concrete_precompile_storage(&snapshot, true)
            .map_err(custody::map_kernel_error)?;
        self.advance_reward_reference_graph_block(&mut snapshot, period)
            .map_err(custody::map_kernel_error)?;
        let canonical = canonical_concrete_precompile_storage(&snapshot, true)
            .map_err(custody::map_kernel_error)?;
        if before != canonical {
            return Err(FinalChainNativeSessionError::Domain(
                "synthetic empty phase changed serialized native state".into(),
            ));
        }
        for (key, value) in expected_slots {
            // This is the active semantic topology. Physical retained rows
            // (for example a removed V1 queue's uint32 zero count) remain
            // independently checked by the caller's complete concrete reader.
            if !value.is_empty()
                && canonical
                    .get(key)
                    .is_some_and(|allowed| !allowed.contains(value))
            {
                return Err(FinalChainNativeSessionError::Domain(format!(
                    "synthetic pre-reward native row mismatch: {key:?}, actual {value:?}, allowed {:?}",
                    canonical.get(key)
                )));
            }
        }
        for (key, allowed) in &canonical {
            let actual = expected_slots.get(key).cloned().unwrap_or_default();
            let mut jail_list_key = [0; 32];
            jail_list_key[31] = 2;
            // Reviewed bootstrap's fresh-list representation: no proof has
            // created the empty-list row. Complete physical absence is proved
            // by the caller, independently of this semantic representation.
            let fresh_empty_jail_list = key.0 == SLASHING_CONTRACT_ADDRESS
                && key.1 == jail_list_key
                && actual.is_empty()
                && snapshot.slashing_jailed_validators.is_empty()
                && allowed.contains(&vec![0xc0]);
            if !allowed.contains(&actual) && !fresh_empty_jail_list {
                return Err(FinalChainNativeSessionError::Domain(format!(
                    "synthetic pre-reward incomplete native inventory: {key:?}, actual {actual:?}, allowed {allowed:?}"
                )));
            }
        }
        self.native_session_from_state(
            None,
            period,
            snapshot,
            NativeSessionOrigin::HistoricalSimulation,
        )
        .map(|session| FinalChainNativeSimulation { session })
    }

    /// Begins the measured empty-prefix H1 claim-all trace from finalized P0.
    ///
    /// Only reader0/execution1 is supported. The complete zero-reward genesis
    /// topology is checked before changing the private graph context to1. This
    /// does not distribute rewards, advance the source, or publish state. The
    /// caller must bind the concrete P0 source identity to this same history.
    /// The returned port admits only the first direct claim-all at transaction0,
    /// with native gas178728; it rejects queries and other mutations. It has no
    /// rewards, persistence or publication surface. Other trace shapes require
    /// separate qualification at the trace owner.
    pub fn begin_native_trace_claim_all(
        &self,
        execution_period: FinalChainBlockNumber,
        reader_period: FinalChainBlockNumber,
    ) -> std::result::Result<FinalChainNativeSimulation<'_>, FinalChainNativeSessionError> {
        self.begin_native_trace_claim_all_inner(
            execution_period,
            reader_period,
            NativeSessionOrigin::HistoricalTrace,
        )
    }

    /// Begins the seven measured H1/P0 claim-all gas-boundary traces.
    ///
    /// Source qualification and private context binding match
    /// [`Self::begin_native_trace_claim_all`], but a distinct origin admits only
    /// native gas0/1/68728/89999/90000/90001 at first transaction0. Underfunded
    /// preparation authenticates the caller count and binds a read-free terminal;
    /// funded calls use the same zero-payout scalar kernel. Other gas caps and
    /// trace shapes are rejected. This disposable wrapper cannot publish state.
    pub fn begin_native_trace_claim_all_gas_boundaries(
        &self,
        execution_period: FinalChainBlockNumber,
        reader_period: FinalChainBlockNumber,
    ) -> std::result::Result<FinalChainNativeSimulation<'_>, FinalChainNativeSessionError> {
        self.begin_native_trace_claim_all_inner(
            execution_period,
            reader_period,
            NativeSessionOrigin::HistoricalTraceBoundary,
        )
    }

    /// Begins the measured value1 Cornus claim-all guard over finalized P1.
    ///
    /// Only reader1/execution1 or2 is supported. Complete positive P1 semantics
    /// are qualified before advancing private graph context for execution2.
    /// The composition owner must associate its concrete account/raw source
    /// with this same accepted history; this API does not authenticate a generic
    /// independently supplied reader. Only the first direct transaction0 call,
    /// exact selector/value1 and six measured native gas caps are admitted.
    /// Preparation quotes0 without native callbacks; invocation returns the
    /// nonpayable failure. Ordinary value transfer and rollback belong to the
    /// EVM owner. No terminal rewards, persistence or publication are exposed.
    pub fn begin_native_claim_all_nonpayable(
        &self,
        execution_period: FinalChainBlockNumber,
        reader_period: FinalChainBlockNumber,
    ) -> std::result::Result<FinalChainNativeSimulation<'_>, FinalChainNativeSessionError> {
        if reader_period.as_u64() != 1 || !matches!(execution_period.as_u64(), 1 | 2) {
            return Err(FinalChainNativeSessionError::ClaimsScopeUnsupported);
        }
        if execution_period < self.dpos_cornus_period {
            return Err(FinalChainNativeSessionError::PreCornusUnsupported);
        }
        let dpos_state = self
            .dpos_snapshot_at_finalized_block(reader_period)
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        let mut session = self.native_session_from_state(
            None,
            execution_period,
            dpos_state,
            NativeSessionOrigin::ClaimAllNonPayable,
        )?;
        session.qualify_nonpayable_claim_all_source(1)?;
        if execution_period.as_u64() == 2 {
            self.advance_reward_reference_graph_block(&mut session.dpos_state, execution_period)
                .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        }
        session.qualify_nonpayable_claim_all_source(execution_period.as_u64())?;
        Ok(FinalChainNativeSimulation { session })
    }

    fn begin_native_trace_claim_all_inner(
        &self,
        execution_period: FinalChainBlockNumber,
        reader_period: FinalChainBlockNumber,
        origin: NativeSessionOrigin,
    ) -> std::result::Result<FinalChainNativeSimulation<'_>, FinalChainNativeSessionError> {
        if execution_period.as_u64() != 1 || reader_period != FinalChainBlockNumber::GENESIS {
            return Err(FinalChainNativeSessionError::ClaimsScopeUnsupported);
        }
        if execution_period < self.dpos_cornus_period {
            return Err(FinalChainNativeSessionError::PreCornusUnsupported);
        }
        let dpos_state = self
            .dpos_snapshot_at_finalized_block(reader_period)
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        let mut session =
            self.native_session_from_state(None, execution_period, dpos_state, origin)?;
        session.qualify_trace_claim_all_source()?;
        self.advance_reward_reference_graph_block(&mut session.dpos_state, execution_period)
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        Ok(FinalChainNativeSimulation { session })
    }
}
impl FinalChainNativeSimulation<'_> {
    /// Returns the fixed correction identity of this disposable simulation.
    pub fn correction_stage(&self) -> rustaxa_types::evm_correction::CorrectionStage {
        self.session.correction_stage()
    }

    /// Returns retained input spans for exactly the last completed invocation.
    pub fn input_aliases(
        &mut self,
        id: FinalChainNativeInvocationId,
    ) -> Result<Vec<FinalChainNativeInputAlias>, FinalChainNativeSessionError> {
        self.session.input_aliases(id)
    }

    /// Returns observations recorded after successful source selections.
    #[cfg(feature = "synthetic-fixtures")]
    pub fn synthetic_origins(&self) -> &[SyntheticNativeOrigin] {
        &self.session.synthetic_origins
    }

    /// Reads borrowed-input effects without exposing publication authority.
    pub fn input_mutations(
        &mut self,
        id: FinalChainNativeInvocationId,
    ) -> std::result::Result<Vec<FinalChainNativeInputMutation>, FinalChainNativeSessionError> {
        self.session.input_mutations(id)
    }

    /// Prepares one exact native request against this private historical view.
    pub fn prepare(
        &mut self,
        request: &FinalChainNativeRequest,
        state: &dyn FinalChainNativeStateRead,
    ) -> std::result::Result<FinalChainNativeGasQuote, FinalChainNativeSessionError> {
        self.session.prepare(request, state)
    }

    /// Invokes the exact prepared request and advances only this private view.
    pub fn invoke(
        &mut self,
        request: &FinalChainNativeRequest,
        quote: FinalChainNativeGasQuote,
        state: &dyn FinalChainNativeStateRead,
    ) -> std::result::Result<FinalChainNativeInvocationResult, FinalChainNativeSessionError> {
        self.session.invoke(request, quote, state)
    }
}
