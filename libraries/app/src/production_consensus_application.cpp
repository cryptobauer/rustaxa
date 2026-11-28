#ifdef RUSTAXA_ENABLE
#include "cli/config.hpp"
#include "app/production_consensus_application.hpp"
#include "consensus/native_config_projection.hpp"
#include "rustaxa/selected_production_config.hpp"
#include "consensus/consensus_application.hpp"
#include <memory>
#include <stdexcept>
#include <utility>

namespace taraxa {
namespace {
FullNodeConfig validatedNodeConfig(const cli::Config& cli_config) {
  if (!cli_config.nodeConfigured()) {
    throw std::runtime_error("PRODUCTION_SELECTED_NODE_CONFIG_REQUIRED");
  }
  auto config = cli_config.getNodeConfiguration();
  config.validate();
  if (config.db_config.rebuild_db || config.db_config.migrate_only || config.db_config.migrate_receipts_by_period ||
      config.db_config.db_revert_to_period != 0 || config.db_config.rebuild_db_period != 0) {
    throw std::runtime_error("PRODUCTION_EXISTING_STATE_REQUIRED");
  }
  if (!config.genesis.dag_genesis_block.verifySig()) {
    throw std::runtime_error("PRODUCTION_SELECTED_GENESIS_SIGNATURE_INVALID");
  }
  return config;
}
}  // namespace

}  // namespace taraxa

namespace rustaxa {
NativeSelectedProductionConfigBuilder::NativeSelectedProductionConfigBuilder(const taraxa::cli::Config& cli)
    : config_(taraxa::validatedNodeConfig(cli)) {}

std::unique_ptr<NativeSelectedProductionConfig> NativeSelectedProductionConfigBuilder::capture() const {
  auto bootstrap = taraxa::makeConsensusBootstrapConfig(config_, 0, {});
  const auto& policy = config_.genesis.state.hardforks.soleirolia_hf;
  return std::unique_ptr<NativeSelectedProductionConfig>(
      new NativeSelectedProductionConfig(std::move(bootstrap), policy.trx_max_gas_limit, policy.trx_min_gas_price));
}

rust::Box<BridgeConsensusApplication> NativeSelectedProductionConfigBuilder::open() const {
  return taraxa::openProductionConsensusApplication(capture(), config_);
}
}  // namespace rustaxa

namespace taraxa {
rust::Box<rustaxa::BridgeConsensusApplication> createQualifiedProductionApplication(const cli::Config& cli_config) {
  return rustaxa::NativeSelectedProductionConfigBuilder(cli_config).open();
}
}  // namespace taraxa
#endif
