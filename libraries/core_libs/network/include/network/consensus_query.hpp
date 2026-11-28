#pragma once

#ifdef RUSTAXA_ENABLE

#include <memory>
#include <stdexcept>

#include "common/app_base.hpp"
#include "common/jsoncpp.hpp"
#include "rustaxa-bridge/ffi.rs.h"

namespace taraxa::net {

/** Shared read-only query client for RPC, GraphQL and network status. */
using ConsensusQueryApiPtr = std::shared_ptr<rust::Box<rustaxa::BridgeConsensusQueryApi>>;
using ConsensusQueryClient = ConsensusQueryApiPtr;

/** Reads the public PBFT schedule payload for a period. Missing periods return JSON null. */
inline Json::Value consensusPbftScheduleBlock(const ConsensusQueryClient& query, uint64_t period) {
  const auto json = (*query)->consensus_query_pbft_schedule_block_json(period);
  return util::parse_json(std::string_view(json.data(), json.size()));
}

/** Returns finalized and nonempty PBFT periods. A missing client is an error. */
inline PbftProgress consensusPbftProgress(const ConsensusQueryClient& query) {
  if (!query) {
    throw std::invalid_argument("Consensus query client is unavailable");
  }
  const auto progress = (*query)->consensus_query_chain_stats();
  return {progress.pbft_period, progress.non_empty_pbft_periods};
}

}  // namespace taraxa::net

#endif  // RUSTAXA_ENABLE
