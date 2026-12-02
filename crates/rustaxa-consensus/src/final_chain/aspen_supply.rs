//! Stores and checks the Aspen supply state and fixed-point yield encoding.

use super::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum AspenSupplyState {
    /// Aspen-part-two migration has not been applied; keep legacy minted-token counter.
    Unmigrated {
        minted_tokens: StoredDposTokenAmount,
    },
    /// Aspen-part-two migration completed for this snapshot.
    Migrated {
        total_supply: StoredDposTokenAmount,
        current_yield: AspenYield,
    },
}

/// Aspen part-two yield fraction scaled by `ASPEN_YIELD_PRECISION`.
///
/// This lifecycle value is consensus-private: public and CXX query boundaries
/// continue to expose the legacy `u64`, while the wrapper prevents supply
/// amounts and persisted yield from being interchanged inside reward planning.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(transparent)]
pub(super) struct AspenYield(pub(super) u64);

impl AspenYield {
    pub(super) const fn as_u64(self) -> u64 {
        self.0
    }
}

impl Default for AspenSupplyState {
    fn default() -> Self {
        Self::Unmigrated {
            minted_tokens: StoredDposTokenAmount::default(),
        }
    }
}

impl AspenSupplyState {
    pub(super) fn total_supply(&self) -> Option<&StoredDposTokenAmount> {
        match self {
            Self::Migrated { total_supply, .. } => Some(total_supply),
            Self::Unmigrated { .. } => None,
        }
    }

    pub(super) fn current_yield(&self) -> Option<AspenYield> {
        match self {
            Self::Migrated { current_yield, .. } => Some(*current_yield),
            Self::Unmigrated { .. } => None,
        }
    }

    pub(super) fn minted_tokens(&self) -> Option<&StoredDposTokenAmount> {
        match self {
            Self::Unmigrated { minted_tokens } => Some(minted_tokens),
            Self::Migrated { .. } => None,
        }
    }
}

/// Validates monotonic Aspen provenance across consecutive persisted snapshots.
///
/// Missing block snapshots are tolerated by the loader, but among snapshots
/// that are present the pre-migration minted counter and post-migration total
/// supply may only increase. Once migration is recorded, returning to the
/// legacy minted-counter phase is corrupt because it could reapply configured
/// genesis and generated-reward inputs on restart.
pub(super) fn validate_aspen_supply_history(
    previous: &AspenSupplyState,
    current: &AspenSupplyState,
) -> Result<(), anyhow::Error> {
    match (previous, current) {
        (
            AspenSupplyState::Unmigrated {
                minted_tokens: previous,
            },
            AspenSupplyState::Unmigrated {
                minted_tokens: current,
            },
        ) => anyhow::ensure!(
            current.amount().as_u256() >= previous.amount().as_u256(),
            "FINAL_CHAIN_DPOS_ASPEN_MINTED_TOKENS_REGRESSION"
        ),
        (AspenSupplyState::Unmigrated { .. }, AspenSupplyState::Migrated { .. }) => {}
        (AspenSupplyState::Migrated { .. }, AspenSupplyState::Unmigrated { .. }) => {
            anyhow::bail!("FINAL_CHAIN_DPOS_ASPEN_MIGRATION_PHASE_REGRESSION")
        }
        (
            AspenSupplyState::Migrated {
                total_supply: previous,
                ..
            },
            AspenSupplyState::Migrated {
                total_supply: current,
                ..
            },
        ) => anyhow::ensure!(
            current.amount().as_u256() >= previous.amount().as_u256(),
            "FINAL_CHAIN_DPOS_ASPEN_TOTAL_SUPPLY_REGRESSION"
        ),
    }
    Ok(())
}
