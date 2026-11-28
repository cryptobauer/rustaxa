#pragma once
#ifdef RUSTAXA_ENABLE
#include "config/config.hpp"
#include "rustaxa-native-config/src/lib.rs.h"
#include <algorithm>
#include <array>
#include <cstddef>
#include <cstdint>
#include <stdexcept>

namespace taraxa {
namespace production_config_detail {
template <typename Value>
std::array<uint8_t, 32> toBridgeU256(const Value& value) {
  std::array<uint8_t, 32> out{};
  const auto bytes = dev::toBigEndian(value);
  if (bytes.size() > out.size()) {
    throw std::runtime_error("u256 value exceeds 32 bytes");
  }
  std::copy(bytes.begin(), bytes.end(), out.begin() + static_cast<std::ptrdiff_t>(out.size() - bytes.size()));
  return out;
}
/** Supplies the configured policy and observed head for historical transaction admission. */
template <typename Request>
void setHistoricalAdmissionPolicy(Request& request, const FullNodeConfig& config, uint64_t head) {
  const auto& hardforks = config.genesis.state.hardforks;
  request.expected_chain_id = config.genesis.chain_id;
  request.maximum_gas_limit = hardforks.soleirolia_hf.trx_max_gas_limit;
  request.minimum_gas_price = toBridgeU256(val_t(hardforks.soleirolia_hf.trx_min_gas_price));
  request.last_block_number = head;
  request.cornus_active = hardforks.isOnCornusHardfork(head);
}
}  // namespace production_config_detail
rust::Vec<rustaxa::GenesisAccount> makeGenesisAccounts(const state_api::Config& config);
rust::Vec<rustaxa::GenesisValidator> makeGenesisValidators(const state_api::Config& config);
rustaxa::GenesisDposConfig makeGenesisDposConfig(const state_api::DPOSConfig& config,
                                              uint64_t dag_vdf_sortition_total_vote_count_until_period);
rustaxa::FinalChainRewardsConfig makeFinalChainRewardsConfig(const FullNodeConfig& config);
rustaxa::ConsensusApplicationBootstrapConfig makeConsensusBootstrapConfig(
    const FullNodeConfig& config, std::uint64_t committed_period,
    const std::array<std::uint8_t, 32>& committed_root);
}  // namespace taraxa
#endif
