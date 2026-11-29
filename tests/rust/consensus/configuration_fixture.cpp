#include "configuration_fixture.hpp"

#include "app/app.hpp"
#include "consensus/consensus_application.hpp"
#include "native_config_projection.hpp"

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

std::unique_ptr<rustaxa::NativeSelectedProductionConfig> selectFixtureConfig(const cli::Config& cli) {
  const auto config = validatedNodeConfig(cli);
  const auto& policy = config.genesis.state.hardforks.soleirolia_hf;
  return std::make_unique<rustaxa::NativeSelectedProductionConfig>(
      makeConsensusBootstrapConfig(config, 0, {}), policy.trx_max_gas_limit, policy.trx_min_gas_price);
}

rust::Box<rustaxa::BridgeConsensusApplication> openFixtureApplication(const cli::Config& cli) {
  auto selected = selectFixtureConfig(cli);
  const auto& config = cli.getNodeConfiguration();
  std::vector<rustaxa::BorrowedVrfKey> keys;
  keys.reserve(config.wallets.size());
  std::ranges::transform(config.wallets, std::back_inserter(keys), [](const WalletConfig& wallet) {
    return rustaxa::BorrowedVrfKey{{wallet.vrf_secret.data(), wallet.vrf_secret.size}};
  });
  return openSelectedProductionApplication(rustaxa::import_fixture_startup(
      std::move(selected), rust::String((config.db_path / "state_db").string()), {keys.data(), keys.size()}));
}

void initializeFixtureApp(App& app, const cli::Config& cli) {
  auto settings = cli.getNodeConfiguration();
  auto service = openFixtureApplication(cli);
  for (auto& wallet : settings.wallets) wallet.vrf_secret.ref().cleanse();
  fs::create_directories(settings.log_path);
  settings.InitLogging(settings.getFirstWallet().node_addr);
  const auto genesis_hash = settings.genesis.genesisHash();
  app.initSelected(std::move(settings), genesis_hash, std::make_shared<ConsensusApplication>(std::move(service)));
  for (const auto& name : cli.getEnabledPlugins()) {
    if (const auto plugin = app.getPlugin(name)) plugin->init(cli.getCliOptions());
  }
}
}  // namespace taraxa
