#pragma once

#include "consensus/consensus_application.hpp"
#include "external_evm_state_owner.hpp"

namespace taraxa {
/** Keeps both historical databases open until all fixture queries and recovery calls have finished. */
struct HistoricalApplication {
  SharedConsensusApplication application;
  std::shared_ptr<ExternalEvmStateOwner> state;
};

/** Opens or restores the two databases from config. Recovery errors propagate before either owner escapes. */
HistoricalApplication createHistoricalApplication(const FullNodeConfig& config);
}  // namespace taraxa
