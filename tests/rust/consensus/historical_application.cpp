#include "historical_application.hpp"

#include "consensus/native_config_projection.hpp"

namespace taraxa {
namespace {
class StateRecovery final : public HistoricalState {
 public:
  explicit StateRecovery(ExternalEvmStateOwner& owner) : owner_(owner) {}

  rustaxa::HostFinalChainPreflightReport committed(
      const rustaxa::HostFinalChainPreflightRequest& request) const override {
    return owner_.loadCommittedState(request);
  }

  rustaxa::HostFinalChainPreflightReport discard(rust::Slice<const uint8_t> marker, uint64_t epoch) const override {
    return owner_.discardState(marker, epoch);
  }

 private:
  ExternalEvmStateOwner& owner_;
};
}  // namespace

HistoricalApplication createHistoricalApplication(const FullNodeConfig& config) {
  std::error_code error;
  fs::create_directories(config.db_path, error);
  if (error) throw std::runtime_error("FINAL_CHAIN_STATE_DB_PARENT_CREATE_FAILED: " + error.message());
  auto state = std::make_shared<ExternalEvmStateOwner>(config);
  const auto descriptor = state->lastCommittedStateDescriptor();
  auto application = std::make_shared<ConsensusApplication>(rustaxa::create_consensus_application(
      makeConsensusBootstrapConfig(config, descriptor.blk_num, descriptor.state_root.asArray()),
      config.genesis.state.hardforks.soleirolia_hf.trx_max_gas_limit));
  state->bindApplication(application);
  rustaxa::recover_historical_state(application->service(), StateRecovery{*state});
  return {std::move(application), std::move(state)};
}

}  // namespace taraxa
