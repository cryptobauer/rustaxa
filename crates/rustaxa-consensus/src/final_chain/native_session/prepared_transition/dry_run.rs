//! Disposable native execution with immutable header-bound DPoS rules.
use super::*;

/// Native rules and the read view selected for one finalized EVM call.
pub enum FinalChainCheckpointSimulation<'a> {
    Materialized(Box<FinalChainNativeSimulation<'a>>),
    Imported(Box<FinalChainImportedNativeSimulation<'a>>),
}

/// Runs native calls with the retained configuration and delayed state root.
pub struct FinalChainImportedNativeSimulation<'a> {
    calls: TrieCalls,
    rules: TrieCallRules<'a>,
    delayed: frozen_eligibility::FinalizedEligibility,
}

impl FinalChain {
    pub(crate) fn begin_checkpoint_simulation(
        &self,
        period: FinalChainBlockNumber,
        slashing_account_present: impl Fn(
            FinalChainBlockNumber,
        ) -> Result<bool, FinalChainNativeSessionError>,
    ) -> anyhow::Result<FinalChainCheckpointSimulation<'_>> {
        if let Some(native) = self.begin_imported_native_simulation(period)? {
            Ok(FinalChainCheckpointSimulation::Imported(Box::new(native)))
        } else {
            let native = self
                .begin_native_simulation_with_slashing_accounts(period, slashing_account_present)?;
            Ok(FinalChainCheckpointSimulation::Materialized(Box::new(
                native,
            )))
        }
    }
    /// Opens an imported dry run at a finalized period and its effective delayed root.
    pub fn begin_imported_native_simulation(
        &self,
        period: FinalChainBlockNumber,
    ) -> anyhow::Result<Option<FinalChainImportedNativeSimulation<'_>>> {
        use anyhow::{Context, ensure};
        use rustaxa_types::concrete_state::ConcreteStateRead;
        let Some(reader) = self.imported_concrete_reader()? else {
            return Ok(None);
        };
        ensure!(
            period <= reader.identity().period,
            "Dry run exceeds the committed state"
        );
        let raw = reader
            .dpos_config_rlp_at(period)?
            .context("Missing retained DPoS configuration for simulation")?;
        let policy = frozen_eligibility::EligibilityPolicy::from_config_rlp(
            &raw,
            period,
            &self.rewards_config,
        )?;
        let selected = policy.period.into();
        let delayed =
            frozen_eligibility::FinalizedEligibility::at_header(reader, &self.storage, selected)?;
        Ok(Some(FinalChainImportedNativeSimulation {
            calls: TrieCalls::default(),
            rules: TrieCallRules {
                owner: self,
                raw: raw.into(),
                period,
                delayed: selected,
            },
            delayed,
        }))
    }
}

impl FinalChainImportedNativeSimulation<'_> {
    pub fn correction_stage(&self) -> rustaxa_types::evm_correction::CorrectionStage {
        self.rules.owner.correction_stage_at(self.rules.period)
    }
    pub fn prepare(
        &mut self,
        request: &FinalChainNativeRequest,
        state: &dyn FinalChainNativeStateRead,
    ) -> Result<FinalChainNativeGasQuote, FinalChainNativeSessionError> {
        self.calls
            .prepare(self.rules.owner, self.rules.period, request, state)
    }
    pub fn invoke(
        &mut self,
        request: &FinalChainNativeRequest,
        quote: FinalChainNativeGasQuote,
        state: &dyn FinalChainNativeStateRead,
    ) -> Result<FinalChainNativeInvocationResult, FinalChainNativeSessionError> {
        self.calls
            .invoke(&self.rules, &self.delayed, request, quote, state)
    }
    pub fn input_aliases(
        &self,
        id: FinalChainNativeInvocationId,
    ) -> Result<Vec<FinalChainNativeInputAlias>, FinalChainNativeSessionError> {
        self.calls.input_aliases(id)
    }
    pub fn input_mutations(
        &mut self,
        id: FinalChainNativeInvocationId,
    ) -> Result<Vec<FinalChainNativeInputMutation>, FinalChainNativeSessionError> {
        self.calls.input_mutations(id)
    }
}
