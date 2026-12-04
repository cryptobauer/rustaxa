//! Bind an unpublished session to an exact finalized parent and delayed view.

use super::*;

impl FinalChain {
    /// Selects the retained physical identity from this owner's finalized header.
    pub fn pending_delayed_identity(
        &self,
        pending: FinalChainBlockNumber,
        parent: FinalChainBlockNumber,
    ) -> anyhow::Result<rustaxa_types::concrete_state::ConcreteStateIdentity> {
        anyhow::ensure!(
            self.last_block_number_typed()? == parent && parent.checked_next() == Some(pending),
            "FINAL_CHAIN_DELAYED_PARENT_MISMATCH"
        );
        let period = if let Some(reader) = self.imported_concrete_reader()? {
            let policy = frozen_eligibility::EligibilityPolicy::from_retained_config(
                &reader,
                parent,
                &self.rewards_config,
            )?;
            FinalChainBlockNumber::new(policy.period)
        } else {
            parent.saturating_sub_distance(self.dpos_delegation_delay)
        };
        let raw = self
            .storage
            .final_chain()
            .block_header_raw(period.as_u64())?
            .ok_or_else(|| anyhow::anyhow!("FINAL_CHAIN_DELAYED_HEADER_MISSING"))?;
        let header = StoredFinalChainBlockHeader::try_from(StoredBlockHeaderRlp::new(&raw))?;
        Ok(rustaxa_types::concrete_state::ConcreteStateIdentity {
            period,
            state_root: header.state_root.into(),
        })
    }

    /// Binds an owner-held checkpoint to the pending request and finalized headers.
    pub fn bind_pending_delayed_view(
        &self,
        request_id: [u8; 32],
        epoch: u64,
        generation: u64,
        pending: FinalChainBlockNumber,
        parent: FinalChainBlockNumber,
        reader: std::sync::Arc<rustaxa_storage::ConcreteCheckpointReaders>,
    ) -> anyhow::Result<std::rc::Rc<frozen_eligibility::FrozenEligibility>> {
        let basis = self.reward_scheduler_basis(request_id, epoch, pending, parent)?;
        let selected = self.pending_delayed_identity(pending, parent)?;
        let committed = self.committed_state_descriptor()?;
        anyhow::ensure!(
            reader.committed_identity().period == committed.period
                && reader.committed_identity().state_root == committed.state_root,
            "FINAL_CHAIN_DELAYED_COMMITTED_MISMATCH"
        );
        Ok(std::rc::Rc::new(
            frozen_eligibility::FrozenEligibility::from_owner(
                reader,
                selected,
                request_id,
                (epoch, generation),
                parent.as_u64(),
                pending.as_u64(),
                basis,
            )?,
        ))
    }
    /// Classifies a native contract with this owner's immutable hardfork policy.
    /// Returns `None` for ordinary addresses, including slashing before Magnolia.
    pub fn native_contract_kind(
        &self,
        period: FinalChainBlockNumber,
        address: [u8; 20],
    ) -> Option<FinalChainNativeContractKind> {
        if address == DPOS_CONTRACT_ADDRESS {
            Some(FinalChainNativeContractKind::Dpos)
        } else if address == SLASHING_CONTRACT_ADDRESS && self.magnolia_active(period) {
            Some(FinalChainNativeContractKind::Slashing)
        } else {
            None
        }
    }
}

impl FinalChain {
    /// Begins an unpublished native session for the block immediately after an
    /// exact currently finalized parent.
    ///
    /// The call rejects stale parents and skipped periods. Earlier layouts
    /// outside the qualified Magnolia/Cornus scope require Complete current and
    /// delayed validator-row authority.
    /// It clones and advances DPoS state but does not acquire publication
    /// authority or alter FinalChain snapshots.
    pub fn begin_native_session(
        &self,
        pending_period: FinalChainBlockNumber,
        expected_parent: FinalChainBlockNumber,
    ) -> std::result::Result<FinalChainNativeSession<'_>, FinalChainNativeSessionError> {
        self.begin_native_session_inner(None, pending_period, expected_parent)
    }

    /// Begins an unpublished native session bound to one exact external-EVM
    /// application request.
    ///
    /// Invocation execution is identical to [`Self::begin_native_session`]. The
    /// non-optional binding is retained for the terminal rewards phase, which
    /// rejects a plan prepared for another request.
    pub fn begin_native_session_bound(
        &self,
        request_id: [u8; 32],
        pending_period: FinalChainBlockNumber,
        expected_parent: FinalChainBlockNumber,
    ) -> std::result::Result<FinalChainNativeSession<'_>, FinalChainNativeSessionError> {
        self.begin_native_session_inner(Some(request_id), pending_period, expected_parent)
    }

    /// Begins a publication-bound native session from one authenticated live
    /// StateAPI epoch.
    ///
    /// Application execution must use this constructor after the joint-startup
    /// operation has paired FinalChain with its newly constructed StateAPI.
    /// The scheduler basis is process-local and authorizes only this exact
    /// request, parent, period, and runtime generation.
    pub fn begin_native_session_bound_at_state_api_epoch(
        &self,
        request_id: [u8; 32],
        state_api_epoch: u64,
        pending_period: FinalChainBlockNumber,
        expected_parent: FinalChainBlockNumber,
    ) -> std::result::Result<FinalChainNativeSession<'_>, FinalChainNativeSessionError> {
        let basis = self.reward_scheduler_basis(
            request_id,
            state_api_epoch,
            pending_period,
            expected_parent,
        )?;
        self.begin_native_session_bound_with_scheduler_basis(
            request_id,
            pending_period,
            expected_parent,
            basis,
        )
    }

    /// Opens the same epoch-bound pending session while retaining this exact owner.
    /// This does not grant publication authority or concurrent access.
    pub fn begin_owned_native_session_bound_at_state_api_epoch(
        self: &std::sync::Arc<Self>,
        request_id: [u8; 32],
        state_api_epoch: u64,
        pending_period: FinalChainBlockNumber,
        expected_parent: FinalChainBlockNumber,
    ) -> std::result::Result<FinalChainNativeSession<'static>, FinalChainNativeSessionError> {
        let session = self.begin_native_session_bound_at_state_api_epoch(
            request_id,
            state_api_epoch,
            pending_period,
            expected_parent,
        )?;
        session.into_owned(self)
    }

    pub(in crate::final_chain) fn reward_scheduler_basis(
        &self,
        request_id: [u8; 32],
        state_api_epoch: u64,
        pending_period: FinalChainBlockNumber,
        expected_parent: FinalChainBlockNumber,
    ) -> std::result::Result<
        reward_scheduler::FinalChainRewardSchedulerBasis,
        FinalChainNativeSessionError,
    > {
        let mut runtime = self.reward_scheduler_runtime.lock().map_err(|_| {
            FinalChainNativeSessionError::Domain(
                "final-chain reward scheduler lock poisoned".to_owned(),
            )
        })?;
        runtime
            .observe_live_epoch(state_api_epoch)
            .and_then(|()| {
                runtime.basis(state_api_epoch, expected_parent, pending_period, request_id)
            })
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))
    }

    pub(in crate::final_chain) fn begin_native_session_bound_with_scheduler_basis(
        &self,
        request_id: [u8; 32],
        pending_period: FinalChainBlockNumber,
        expected_parent: FinalChainBlockNumber,
        basis: reward_scheduler::FinalChainRewardSchedulerBasis,
    ) -> std::result::Result<FinalChainNativeSession<'_>, FinalChainNativeSessionError> {
        let mut session =
            self.begin_native_session_inner(Some(request_id), pending_period, expected_parent)?;
        session.reward_scheduler_basis = Some(basis);
        Ok(session)
    }

    pub(super) fn begin_native_session_inner(
        &self,
        request_id: Option<[u8; 32]>,
        pending_period: FinalChainBlockNumber,
        expected_parent: FinalChainBlockNumber,
    ) -> std::result::Result<FinalChainNativeSession<'_>, FinalChainNativeSessionError> {
        let actual_parent = self
            .last_block_number_typed()
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        if actual_parent != expected_parent {
            return Err(FinalChainNativeSessionError::ParentMismatch {
                expected: expected_parent,
                actual: actual_parent,
            });
        }
        if expected_parent.checked_next() != Some(pending_period) {
            return Err(FinalChainNativeSessionError::PendingPeriodMismatch);
        }
        let mut dpos_state = self
            .dpos_snapshot_at_finalized_block(expected_parent)
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        self.advance_reward_reference_graph_block(&mut dpos_state, pending_period)
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        self.native_session_from_state(
            request_id,
            pending_period,
            dpos_state,
            NativeSessionOrigin::PendingPeriod,
        )
    }

    // Earlier layouts require persisted, authenticated shape authority. Keep
    // each existing origin's independently qualified compatibility union.
    pub(in crate::final_chain) fn pending_native_session_requires_complete_layout(
        &self,
        period: FinalChainBlockNumber,
    ) -> bool {
        self.native_session_requires_complete_layout(period, NativeSessionOrigin::PendingPeriod)
    }

    pub(super) fn native_session_requires_complete_layout(
        &self,
        period: FinalChainBlockNumber,
        origin: NativeSessionOrigin,
    ) -> bool {
        match origin {
            NativeSessionOrigin::CurrentHistoricalTrace => {
                !self.magnolia_active(period)
                    && !(self.cacti_active(period) && self.aspen_part_two_active(period))
            }
            NativeSessionOrigin::PendingPeriod | NativeSessionOrigin::HistoricalSimulation => {
                period < self.dpos_cornus_period && !self.magnolia_active(period)
            }
            _ => false,
        }
    }

    pub(super) fn native_session_from_state(
        &self,
        request_id: Option<[u8; 32]>,
        period: FinalChainBlockNumber,
        dpos_state: DposSnapshot,
        origin: NativeSessionOrigin,
    ) -> std::result::Result<FinalChainNativeSession<'_>, FinalChainNativeSessionError> {
        let complete_layout_required = self.native_session_requires_complete_layout(period, origin);
        if complete_layout_required && !dpos_state.has_complete_validator_shapes() {
            return Err(FinalChainNativeSessionError::PreMagnoliaUnsupported);
        }
        // StateTransition retains the reader installed after the preceding
        // commit. A dry runner instead constructs its reader at the selected
        // finalized head. Even delay zero must freeze the pending parent.
        let reader_head = if origin == NativeSessionOrigin::PendingPeriod {
            period.as_u64().saturating_sub(1)
        } else {
            period.as_u64()
        };
        let eligibility_period =
            FinalChainBlockNumber::new(reader_head.saturating_sub(self.dpos_delegation_delay));
        // No delayed query is admitted for the bounded trace origin. Retain its
        // source clone without claiming general live-reader query support.
        #[cfg(feature = "synthetic-fixtures")]
        let mut synthetic_origins = Vec::new();
        let eligibility_state = if origin.is_claim_all_trace()
            || origin == NativeSessionOrigin::CurrentHistoricalTrace
            || origin == NativeSessionOrigin::ClaimAllNonPayable
            || eligibility_period == period
        {
            let selected = dpos_state.clone();
            #[cfg(feature = "synthetic-fixtures")]
            synthetic_origins.push(SyntheticNativeOrigin {
                role: "eligibility_live_clone",
                period,
            });
            selected
        } else {
            let selected = self
                .dpos_snapshot_at_finalized_block(eligibility_period)
                .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
            #[cfg(feature = "synthetic-fixtures")]
            synthetic_origins.push(SyntheticNativeOrigin {
                role: "eligibility_historical",
                period: eligibility_period,
            });
            selected
        };
        self.native_session_from_states(
            request_id,
            period,
            dpos_state,
            origin,
            eligibility_period,
            eligibility_state,
            #[cfg(feature = "synthetic-fixtures")]
            synthetic_origins,
        )
    }

    pub(in crate::final_chain) fn native_session_from_captured_states(
        &self,
        request_id: [u8; 32],
        period: FinalChainBlockNumber,
        mut current: DposSnapshot,
        eligibility_period: FinalChainBlockNumber,
        delayed: DposSnapshot,
    ) -> std::result::Result<FinalChainNativeSession<'_>, FinalChainNativeSessionError> {
        let expected = period
            .checked_sub_distance(1)
            .ok_or(FinalChainNativeSessionError::PendingPeriodMismatch)?
            .saturating_sub_distance(self.dpos_delegation_delay);
        if eligibility_period != expected {
            return Err(FinalChainNativeSessionError::PendingPeriodMismatch);
        }
        self.advance_reward_reference_graph_block(&mut current, period)
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        if self.pending_native_session_requires_complete_layout(period)
            && !current.has_complete_validator_shapes()
        {
            return Err(FinalChainNativeSessionError::PreMagnoliaUnsupported);
        }
        self.native_session_from_states(
            Some(request_id),
            period,
            current,
            NativeSessionOrigin::PendingPeriod,
            eligibility_period,
            delayed,
            #[cfg(feature = "synthetic-fixtures")]
            vec![SyntheticNativeOrigin {
                role: "eligibility_captured",
                period: eligibility_period,
            }],
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "The session binds separate historical states and transition inputs."
    )]
    pub(super) fn native_session_from_states(
        &self,
        request_id: Option<[u8; 32]>,
        period: FinalChainBlockNumber,
        dpos_state: DposSnapshot,
        origin: NativeSessionOrigin,
        eligibility_period: FinalChainBlockNumber,
        eligibility_state: DposSnapshot,
        #[cfg(feature = "synthetic-fixtures")] synthetic_origins: Vec<SyntheticNativeOrigin>,
    ) -> std::result::Result<FinalChainNativeSession<'_>, FinalChainNativeSessionError> {
        let complete_layout_required = self.native_session_requires_complete_layout(period, origin);
        // TraceRunner supplies one live blockstate to every reader callback;
        // normal pending and dry-run origins load real delayed snapshots above.
        if complete_layout_required
            && origin != NativeSessionOrigin::CurrentHistoricalTrace
            && !eligibility_state.has_complete_validator_shapes()
        {
            return Err(FinalChainNativeSessionError::PreMagnoliaUnsupported);
        }
        let period_start_total_vote_count = dpos_state.total_vote_count;
        let period_start_amount_delegated = total_staked_amount(&dpos_state)
            .map_err(|error| FinalChainNativeSessionError::Domain(error.to_string()))?;
        Ok(FinalChainNativeSession {
            final_chain: NativeSessionOwner::Borrowed(self),
            origin,
            #[cfg(feature = "synthetic-fixtures")]
            synthetic_origins,
            request_id,
            reward_scheduler_basis: None,
            pending_period: period,
            period_start_total_vote_count,
            period_start_amount_delegated,
            next_sequence: 0,
            completed_input_invocation: None,
            input_mutations: Vec::new(),
            input_aliases: Vec::new(),
            borrowed_vrf_keys: Default::default(),
            dpos_state,
            captured_rewards_parent: None,
            eligibility_state,
            eligibility_period,
            delayed_physical: None,
            prepared: None,
            aborted: false,
            finished_rewards: false,
            verified_slashing: None,
            trace_readers: std::cell::RefCell::new(trace_reads::TraceReadCaches::default()),
        })
    }
}
