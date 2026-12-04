//! Binds a captured native predecessor to an execution session.

use super::*;

impl<'a> PreparedNativePredecessor<'a> {
    pub(crate) fn into_owned_transition(
        self,
        owner: &Arc<FinalChain>,
        request_id: [u8; 32],
        state_api_epoch: u64,
        generation: u64,
        reader: Arc<rustaxa_storage::ConcreteCheckpointReaders>,
    ) -> std::result::Result<FinalChainPreparedNativeSession, FinalChainNativeSessionError> {
        if !self.matches_owner(owner.as_ref()) {
            return Err(FinalChainNativeSessionError::Domain(
                "native session owner mismatch".into(),
            ));
        }
        let committed = crate::final_chain::FinalChainExternalEvmCommittedStateDescriptor {
            period: self.current.period,
            state_root: self.current.state_root,
        };
        let selected = self.delayed_identity();
        if matches!(self.current.native, NativePredecessorState::Trie) {
            let pending = self.pending_period;
            let source = self.into_owned_source(owner)?;
            return FinalChainPreparedNativeSession::from_trie(
                owner,
                source,
                request_id,
                pending,
                committed,
                selected,
                state_api_epoch,
                generation,
                reader,
            );
        }
        let session = self.owner.native_session_from_captured_states(
            request_id,
            self.pending_period,
            self.current.checkpoint()?.clone(),
            self.delayed.period,
            self.delayed.checkpoint()?.clone(),
        )?;
        let parent = Arc::new(self.current.checkpoint()?.clone());
        let source = self.into_owned_source(owner)?;
        FinalChainPreparedNativeSession::from_captured_session(
            session,
            owner,
            source,
            parent,
            committed,
            selected,
            state_api_epoch,
            generation,
            reader,
        )
    }

    pub(super) fn into_owned_source(
        self,
        owner: &Arc<FinalChain>,
    ) -> std::result::Result<CapturedNativePredecessor, FinalChainNativeSessionError> {
        if !self.matches_owner(owner) {
            return Err(FinalChainNativeSessionError::Domain(
                "native session owner mismatch".into(),
            ));
        }
        Ok(CapturedNativePredecessor {
            owner: Arc::clone(owner),
            pending_period: self.pending_period,
            correction_stage: self.correction_stage,
            head_raw: self.head_raw,
            pairing_raw: self.pairing_raw,
            current: self.current,
            delayed: self.delayed,
            retained_source_bytes: self.retained_source_bytes,
        })
    }

    /// Uses captured native states in a detached probe. The caller must still
    /// qualify the concrete reader and the ordinary account read source.
    #[cfg(test)]
    pub(crate) fn into_execution_probe(
        self,
        request_id: [u8; 32],
        state_api_epoch: u64,
        generation: u64,
        reader: Arc<rustaxa_storage::ConcreteCheckpointReaders>,
    ) -> std::result::Result<FinalChainNativeExecutionProbe<'a>, FinalChainNativeSessionError> {
        if self.owner.correction_stage_at(self.pending_period) != self.correction_stage {
            return Err(FinalChainNativeSessionError::Domain(
                "native probe correction stage unavailable".into(),
            ));
        }
        let committed = crate::final_chain::FinalChainExternalEvmCommittedStateDescriptor {
            period: self.current.period,
            state_root: self.current.state_root,
        };
        let delayed = rustaxa_types::concrete_state::ConcreteStateIdentity {
            period: self.delayed.period,
            state_root: self.delayed.state_root,
        };
        let session = self.owner.native_session_from_captured_states(
            request_id,
            self.pending_period,
            self.current.checkpoint()?.clone(),
            self.delayed.period,
            self.delayed.checkpoint()?.clone(),
        )?;
        FinalChainNativeExecutionProbe::from_captured_session(
            session,
            committed,
            delayed,
            state_api_epoch,
            generation,
            reader,
        )
    }
}

impl CapturedNativePredecessor {
    pub(in crate::final_chain) fn call_rules(&self) -> TrieCallRules<'_> {
        TrieCallRules {
            owner: &self.owner,
            raw: std::borrow::Cow::Borrowed(&self.current.native_raw),
            period: self.current.period,
            delayed: self.delayed.period,
        }
    }
}

pub(in crate::final_chain) struct TrieCallRules<'a> {
    pub(in crate::final_chain) owner: &'a FinalChain,
    pub(in crate::final_chain) raw: std::borrow::Cow<'a, [u8]>,
    pub(in crate::final_chain) period: FinalChainBlockNumber,
    pub(in crate::final_chain) delayed: FinalChainBlockNumber,
}

impl TrieCallRules<'_> {
    pub(in crate::final_chain) fn owner(&self) -> &FinalChain {
        self.owner
    }

    pub(in crate::final_chain) fn trie_config(
        &self,
    ) -> Result<RetainedDposConfig, FinalChainNativeSessionError> {
        let row = Rlp::new(&self.raw);
        let decode = || -> Result<RetainedDposConfig, rlp::DecoderError> {
            Ok(RetainedDposConfig {
                eligibility_balance_threshold: row.val_at(0)?,
                vote_eligibility_balance_step: row.val_at(1)?,
                validator_maximum_stake: row.val_at(2)?,
                minimum_deposit: row.val_at(3)?,
                delegation_locking_period: row.val_at(9)?,
            })
        };
        decode().map_err(|e| FinalChainNativeSessionError::Domain(e.to_string()))
    }

    pub(in crate::final_chain) fn commission_limits(
        &self,
    ) -> Result<(u32, u16), FinalChainNativeSessionError> {
        let config = Rlp::new(&self.raw);
        let decode_error =
            |error: rlp::DecoderError| FinalChainNativeSessionError::Domain(error.to_string());
        Ok((
            config.val_at(7).map_err(decode_error)?,
            config.val_at(6).map_err(decode_error)?,
        ))
    }

    pub(in crate::final_chain) fn trie_eligibility_policy(
        &self,
    ) -> Result<
        crate::native_session::frozen_eligibility::EligibilityPolicy,
        FinalChainNativeSessionError,
    > {
        let policy = crate::native_session::frozen_eligibility::EligibilityPolicy::from_config_rlp(
            &self.raw,
            self.period,
            &self.owner.rewards_config,
        )
        .map_err(|e| FinalChainNativeSessionError::Domain(e.to_string()))?;
        if policy.period != self.delayed.as_u64() {
            return Err(FinalChainNativeSessionError::PendingPeriodMismatch);
        }
        Ok(policy)
    }
}

pub(in crate::final_chain) struct RetainedDposConfig {
    pub(in crate::final_chain) eligibility_balance_threshold: ethereum_types::U256,
    pub(in crate::final_chain) vote_eligibility_balance_step: ethereum_types::U256,
    pub(in crate::final_chain) validator_maximum_stake: ethereum_types::U256,
    pub(in crate::final_chain) minimum_deposit: ethereum_types::U256,
    pub(in crate::final_chain) delegation_locking_period: u32,
}

impl RetainedDposConfig {
    pub(in crate::final_chain) fn votes(
        &self,
        stake: ethereum_types::U256,
        aspen: bool,
    ) -> Result<u64, FinalChainNativeSessionError> {
        use ethereum_types::U256;
        let amount = if stake >= self.eligibility_balance_threshold {
            stake
        } else if aspen && stake >= self.validator_maximum_stake {
            self.validator_maximum_stake
        } else {
            return Ok(0);
        };
        let votes = amount
            .checked_div(self.vote_eligibility_balance_step)
            .ok_or_else(|| {
                FinalChainNativeSessionError::Domain("Zero vote eligibility balance step".into())
            })?;
        if votes > U256::from(u64::MAX) {
            return Err(FinalChainNativeSessionError::Domain(
                "Vote count exceeds uint64".into(),
            ));
        }
        Ok(votes.low_u64())
    }
}
