//! Selects the correction rules, native configuration, and execution profile.

use super::*;

impl FinalChain {
    /// Selects the pinned public Go batched transaction lifecycle in a fixture.
    /// Concrete StateAPI execution remains the default. This is a construction
    /// input, retained separately from durable state and the cleanup timer.
    #[cfg(feature = "synthetic-fixtures")]
    pub fn configure_synthetic_batched_lifecycle(&mut self) {
        self.synthetic_batched_lifecycle = true;
    }

    /// Selects isolated rules before this owner is shared. No network activation
    /// or persistent rule selection is implied; reopen must select the same stage.
    #[must_use]
    pub fn with_correction_stage(
        mut self,
        stage: rustaxa_types::evm_correction::CorrectionStage,
    ) -> Self {
        self.correction_policy = FinalChainCorrectionPolicy::Fixed(stage);
        self
    }

    /// Selects an inclusive correction boundary before this owner is shared.
    /// `None` keeps historical rules. This method does not verify the network,
    /// configuration, boundary approval, or durable schedule enrollment.
    #[must_use]
    pub fn with_correction_activation(mut self, activation: Option<FinalChainBlockNumber>) -> Self {
        self.correction_policy = FinalChainCorrectionPolicy::Activation(activation);
        self
    }

    /// Returns the immutable correction rules for the execution period.
    /// Fixed correction owners retain their selected stage at every period.
    pub fn correction_stage_at(
        &self,
        period: FinalChainBlockNumber,
    ) -> rustaxa_types::evm_correction::CorrectionStage {
        use rustaxa_types::evm_correction::CorrectionStage;
        match self.correction_policy {
            FinalChainCorrectionPolicy::Fixed(stage) => stage,
            FinalChainCorrectionPolicy::Activation(Some(boundary)) if period >= boundary => {
                CorrectionStage::SlashingHardError
            }
            FinalChainCorrectionPolicy::Activation(_) => CorrectionStage::Historical,
        }
    }

    /// Reads the exact constructor configuration with this owner's current,
    /// immutable correction selection. This is not native-state authority.
    pub(crate) fn native_execution_configuration(
        &self,
    ) -> crate::execution_configuration::NativeExecutionConfiguration {
        match self.correction_policy {
            FinalChainCorrectionPolicy::Fixed(stage) => self.native_configuration_seed.fixed(stage),
            FinalChainCorrectionPolicy::Activation(boundary) => {
                self.native_configuration_seed.activation(boundary)
            }
        }
    }

    /// Captures native source inputs from one storage sequence. The result
    /// borrows this owner but grants no execution or publication authority.
    ///
    /// External callers cannot create this crate-owned input capability.
    ///
    /// ```compile_fail
    /// use rustaxa_consensus::FinalChain;
    /// fn capture(owner: &FinalChain) {
    ///     let _ = owner.capture_native_predecessor(1_u64.into(), todo!());
    /// }
    /// ```
    pub(crate) fn capture_native_predecessor(
        &self,
        pending_period: FinalChainBlockNumber,
        limits: NativePredecessorLimits,
    ) -> Result<NativePredecessorCapture<'_>> {
        native_predecessor::capture(self, pending_period, limits)
    }

    /// Returns the configured block gas limit used when materializing legacy
    /// FinalChain block headers.
    ///
    /// The value is immutable for the runtime. External-EVM publication
    /// planning uses it to derive header RLP and hash bytes without taking
    /// ownership of EVM execution or storage commit.
    pub(crate) fn block_gas_limit(&self) -> rustaxa_types::FinalChainGas {
        self.block_gas_limit
    }

    /// Returns the genesis timestamp used by genesis header materialization.
    ///
    /// Non-genesis PBFT metadata supplies its own timestamp; this accessor keeps
    /// the external-EVM publication planner on the same codec path as native
    /// Rust finalization.
    pub(crate) fn genesis_timestamp(&self) -> u64 {
        self.genesis_timestamp
    }

    /// Reports whether Ficus-native DPoS rules apply to `period`.
    ///
    /// The activation boundary is inclusive. `FinalChainBlockNumber::MAX` is
    /// the explicit disabled sentinel, so it never activates even when queried
    /// with the largest representable period.
    pub(crate) fn ficus_active_at(&self, period: FinalChainBlockNumber) -> bool {
        self.ficus_activation_period != FinalChainBlockNumber::MAX
            && period >= self.ficus_activation_period
    }

    /// Returns instruction rules from this owner's immutable fork configuration.
    pub fn pbft_execution_instruction_phase(
        &self,
        period: FinalChainBlockNumber,
    ) -> crate::pbft_execution_validation::PbftInstructionPhase {
        use crate::pbft_execution_validation::PbftInstructionPhase;
        if self.cacti_active(period) {
            PbftInstructionPhase::Cacti
        } else if self.ficus_active_at(period) {
            PbftInstructionPhase::Ficus
        } else {
            PbftInstructionPhase::Californicum
        }
    }

    /// Returns the envelope rule for the selected execution period.
    pub fn pbft_execution_cornus(&self, period: FinalChainBlockNumber) -> bool {
        self.is_on_cornus(period)
    }

    /// Returns the gas limit bound to this execution owner.
    pub fn pbft_execution_block_gas_limit(&self) -> FinalChainGas {
        self.block_gas_limit
    }

    pub(super) fn is_on_cornus(&self, block_number: FinalChainBlockNumber) -> bool {
        block_number >= self.dpos_cornus_period
    }

    pub(super) fn magnolia_active(&self, block_number: FinalChainBlockNumber) -> bool {
        block_number >= self.rewards_config.magnolia_period
    }

    pub(super) fn cacti_active(&self, block_number: FinalChainBlockNumber) -> bool {
        block_number >= self.rewards_config.cacti_period
    }

    /// Selects protocol code updates from this owner's effective fork configuration.
    ///
    /// `dpos_code_empty` describes the current account's code size, including an
    /// absent account. FinalChain always owns its required DPoS configuration
    /// and native registry, corresponding to Go's non-nil DPoS API constructor.
    /// Registry presence is independent of Magnolia and account existence. A
    /// nil-DPoS Go composition is not represented by this owner.
    pub fn native_code_updates(
        &self,
        period: FinalChainBlockNumber,
        dpos_code_empty: bool,
    ) -> Vec<rustaxa_types::native_code::NativeCodeUpdate> {
        rustaxa_types::native_code::code_updates(
            period.as_u64(),
            self.rewards_config.aspen_part_one_period.as_u64(),
            self.dpos_cornus_period.as_u64(),
            true,
            dpos_code_empty,
        )
    }
}
