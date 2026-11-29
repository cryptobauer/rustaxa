#ifdef RUSTAXA_ENABLE
#include "app/production_consensus_application.hpp"

#include <cstring>
#include <memory>
#include <stdexcept>
#include <utility>

#include "app/app.hpp"
#include "cli/config.hpp"
#include "cli/tools.hpp"
#include "config/version.hpp"
#include "consensus/consensus_application.hpp"
#include "consensus/native_config_projection.hpp"
#include "rustaxa/selected_production_config.hpp"

namespace taraxa {
namespace {
std::optional<ConnectionConfig> hostConnection(const rust::Vec<rustaxa::HostConnection>& selected,
                                               const std::string& listen_ip) {
  if (selected.empty()) return std::nullopt;
  const auto& endpoint = selected.front();
  ConnectionConfig result;
  result.address = boost::asio::ip::make_address(listen_ip);
  if (endpoint.has_http) result.http_port = endpoint.http_port;
  if (endpoint.has_ws) result.ws_port = endpoint.ws_port;
  result.threads_num = endpoint.threads;
  return result;
}

NetworkConfig hostNetwork(const rustaxa::HostNetwork& selected) {
  NetworkConfig result;
  result.listen_ip = std::string(selected.listen_ip);
  result.public_ip = std::string(selected.public_ip);
  result.listen_port = selected.listen_port;
  for (const auto& peer : selected.boot_nodes) {
    result.boot_nodes.push_back({std::string(peer.id), std::string(peer.ip), peer.port});
  }
  for (const auto& id : selected.priority_nodes) {
    result.trusted_nodes.emplace(std::string(id));
  }
  result.transaction_interval_ms = selected.transaction_interval_ms;
  result.ideal_peer_count = selected.ideal_peer_count;
  result.max_peer_count = selected.max_peer_count;
  result.sync_level_size = selected.sync_level_size;
  result.num_threads = selected.worker_threads;
  result.packets_processing_threads = selected.packets_processing_threads;
  result.peer_blacklist_timeout = selected.peer_blacklist_timeout;
  result.disable_peer_blacklist = selected.disable_peer_blacklist;
  result.deep_syncing_threshold = selected.deep_syncing_threshold;
  result.rpc = hostConnection(selected.rpc, result.listen_ip);
  result.graphql = hostConnection(selected.graphql, result.listen_ip);
  if (!selected.prometheus.empty()) {
    const auto& endpoint = selected.prometheus.front();
    result.prometheus = PrometheusConfig{result.listen_ip, endpoint.port, endpoint.polling_interval_ms};
  }
  const auto& ddos = selected.ddos;
  result.ddos_protection.vote_accepting_periods = ddos.vote_accepting_periods;
  result.ddos_protection.vote_accepting_rounds = ddos.vote_accepting_rounds;
  result.ddos_protection.vote_accepting_steps = ddos.vote_accepting_steps;
  result.ddos_protection.log_packets_stats = ddos.log_packets_stats;
  result.ddos_protection.packets_stats_time_period_ms = std::chrono::milliseconds(ddos.packets_stats_time_period_ms);
  result.ddos_protection.peer_max_packets_processing_time_us =
      std::chrono::microseconds(ddos.peer_max_packets_processing_time_us);
  result.ddos_protection.peer_max_packets_queue_size_limit = ddos.peer_max_packets_queue_size_limit;
  result.ddos_protection.max_packets_queue_size = ddos.max_packets_queue_size;
  return result;
}

logger::Config hostLogProfile(const rustaxa::HostLogProfile& profile, const fs::path& log_path) {
  logger::Config result;
  result.name = std::string(profile.name);
  result.verbosity = static_cast<logger::Verbosity>(profile.verbosity);
  for (const auto& channel : profile.channels) {
    result.channels[std::string(channel.name)] = static_cast<uint16_t>(channel.verbosity);
  }
  for (const auto& sink : profile.sinks) {
    logger::Config::OutputConfig output;
    output.type = sink.file ? "file" : "console";
    output.format = std::string(sink.format);
    if (sink.file) {
      output.target = log_path.string();
      output.file_name = std::string(sink.file_name);
      output.max_size = sink.max_size;
      output.rotation_size = sink.rotation_size;
      output.time_based_rotation = std::string(sink.time_based_rotation);
    }
    result.outputs.push_back(std::move(output));
  }
  return result;
}

FullNodeConfig hostConfig(const rustaxa::HostStartupSettings& selected) {
  FullNodeConfig result;
  result.data_path = std::string(selected.data_path);
  result.db_path = std::string(selected.storage_path);
  result.network = hostNetwork(selected.network);
  result.final_chain_cache_in_blocks = selected.final_chain_cache_in_blocks;
  result.propose_dag_gas_limit = selected.propose_dag_gas_limit;
  result.propose_pbft_gas_limit = selected.propose_pbft_gas_limit;
  result.transactions_pool_size = selected.transactions_pool_size;
  result.blocks_gas_pricer = selected.blocks_gas_pricer;
  result.report_malicious_behaviour = selected.report_malicious_behaviour;
  result.db_config.db_snapshot_each_n_pbft_block = selected.db_snapshot_each_n_pbft_block;
  result.db_config.db_max_snapshots = selected.db_max_snapshots;
  result.db_config.db_max_open_files = selected.db_max_open_files;
  result.genesis.chain_id = selected.chain_id;
  result.genesis.dag.gas_limit = selected.dag_gas_limit;
  result.genesis.state.dpos.delegation_delay = selected.delegation_delay;
  const auto& dag = selected.signed_dag_block;
  result.genesis.dag_genesis_block = DagBlock(dev::RLP(dev::bytesConstRef(dag.data(), dag.size())));
  result.opts_final_chain.expected_max_trx_per_block = 1000;
  result.opts_final_chain.max_trie_full_node_levels_to_cache = 4;

  result.wallets.reserve(selected.wallets.size());
  for (const auto& identity : selected.wallets) {
    result.wallets.emplace_back(dev::Public(identity.node_public_key.data(), dev::Public::ConstructFromPointer),
                                addr_t(identity.address.data(), addr_t::ConstructFromPointer),
                                vrf_wrapper::vrf_pk_t(identity.vrf_public_key.data(),
                                                      vrf_wrapper::vrf_pk_t::ConstructFromPointer));
  }
  return result;
}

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
// The logging worker owns the active sinks until it installs their replacement.
struct SelectedHostLogging {
  rust::Box<rustaxa::LoggingReload> reload;
  addr_t node;
  std::vector<logger::Config> active;

  void apply(const rustaxa::HostLogging& selected) {
    const fs::path path{std::string(selected.log_path)};
    fs::create_directories(path);
    std::vector<logger::Config> next;
    next.reserve(selected.profiles.size());
    for (const auto& profile : selected.profiles) next.push_back(hostLogProfile(profile, path));
    for (auto& profile : next) profile.InitLogging(node);
    active.swap(next);
  }
};

void App::configureLogging(rustaxa::HostStartup& startup, const addr_t& node) {
  selected_logging_ = std::make_shared<SelectedHostLogging>(startup.take_logging_reload(), node,
                                                           std::vector<logger::Config>{});
  selected_logging_->apply(startup.host_settings().logging);
}

void App::updateSelectedLogging() {
  for (const auto& replacement : selected_logging_->reload->changed_logging()) {
    selected_logging_->apply(replacement);
    selected_logging_->reload->accept_logging();
  }
}

bool hasExplicitTomlConfig(int argc, char* argv[]) {
  for (int index = 1; index < argc; ++index) {
    const std::string_view argument(argv[index]);
    if (argument == "--command=config" ||
        (argument == "--command" && index + 1 < argc && std::string_view(argv[index + 1]) == "config")) return true;
    if (argument == "--config" && index + 1 < argc && std::string_view(argv[index + 1]).ends_with(".toml")) return true;
    if (argument.starts_with("--config=") && argument.ends_with(".toml")) return true;
  }
  return false;
}

rust::Box<rustaxa::HostStartup> selectExistingTomlNode(int argc, char* argv[]) {
  std::vector<rustaxa::ProcessArgument> arguments;
  arguments.reserve(argc - 1);
  for (int index = 1; index < argc; ++index) {
    arguments.push_back({{reinterpret_cast<uint8_t*>(argv[index]), std::strlen(argv[index])}});
  }
  return rustaxa::resolve_process_node(
      {arguments.data(), arguments.size()}, cli::tools::getTaraxaDataDefaultDir(), std::thread::hardware_concurrency(),
      {TARAXA_DB_MAJOR_VERSION, TARAXA_DB_MINOR_VERSION, TARAXA_MAJOR_VERSION, TARAXA_MINOR_VERSION,
       TARAXA_PATCH_VERSION, TARAXA_NET_VERSION});
}

bool initializeExistingTomlNode(App& app, int argc, char* argv[]) {
  auto selected = selectExistingTomlNode(argc, argv);
  if (selected->config_only()) return false;
  initializeExistingTomlNode(app, *selected);
  return true;
}

void initializeExistingTomlNode(App& app, rustaxa::HostStartup& selected) {
  std::vector<dev::Secret> keys(selected.host_settings().wallets.size());
  for (size_t index = 0; index < keys.size(); ++index) {
    auto& key = keys[index];
    selected.take_node_key(index, {key.writable().data(), key.size});
  }
  const auto& host = selected.host_settings();
  for (const auto& name : host.plugins.active) app.enablePlugin(std::string(name));
  auto settings = hostConfig(host);
  const h256 genesis_hash(host.storage_genesis_hash.data(), h256::ConstructFromPointer);
  auto application =
      std::make_shared<ConsensusApplication>(openSelectedProductionApplication(selected.take_production_startup()),
                                             std::make_shared<HostNodeKeys>(std::move(keys)));
  app.configureLogging(selected, settings.getFirstWallet().node_addr);
  app.initSelected(std::move(settings), genesis_hash, std::move(application), selected.host_settings().plugins);
}

rust::Box<rustaxa::BridgeConsensusApplication> createQualifiedProductionApplication(const cli::Config& cli_config) {
  return rustaxa::NativeSelectedProductionConfigBuilder(cli_config).open();
}
}  // namespace taraxa
#endif
