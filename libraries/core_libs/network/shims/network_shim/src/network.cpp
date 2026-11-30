#include "network/network.hpp"

#include <algorithm>
#include <mutex>
#include <stdexcept>
#include <utility>

#include "config/config.hpp"
#include "config/version.hpp"
#include "consensus/consensus_application.hpp"
#include "common/jsoncpp.hpp"
#include "logger/logger.hpp"
#include "rust/cxx.h"
#include "rustaxa-bridge/src/production_ffi.rs.h"

namespace taraxa {
namespace {

dev::Public asPublicKey(const std::array<uint8_t, 64>& peer_id) {
  return dev::Public(peer_id.data(), dev::Public::ConstructFromPointer);
}

}  // namespace

struct Network::Impl {
  Impl(const FullNodeConfig& config, const SharedConsensusApplication& application)
      : application(application),
        node_id(config.getFirstWallet().node_pk),
        info_log(logger::createLogger(logger::Verbosity::Info, "NETWORK", config.getFirstWallet().node_addr)),
        warning_log(logger::createLogger(logger::Verbosity::Warning, "NETWORK", config.getFirstWallet().node_addr)),
        http_info(logger::createLogger(logger::Verbosity::Silent, "HTTP", config.getFirstWallet().node_addr)),
        http_debug(logger::createLogger(logger::Verbosity::Debug, "HTTP", config.getFirstWallet().node_addr)),
        http_error(logger::createLogger(logger::Verbosity::Error, "HTTP", config.getFirstWallet().node_addr)) {}

  std::weak_ptr<ConsensusApplication> application;
  const dev::Public node_id;
  logger::Logger info_log;
  logger::Logger warning_log;
  logger::Logger http_info;
  logger::Logger http_debug;
  logger::Logger http_error;
  rustaxa::ProductionNetworkStartup settings{};
  Json::Value rpc_settings;
  Json::Value graphql_settings;
  std::vector<dev::Secret> fixture_keys;
  std::shared_ptr<const rustaxa::BridgeProductionNetwork> network() const {
    std::lock_guard lock(mutex);
    return host;
  }

  std::mutex observation_mutex;
  mutable std::mutex mutex;
  std::shared_ptr<const rustaxa::BridgeProductionNetwork> host;
  bool isolated = false;
};

Network::Network(const FullNodeConfig& config, SharedConsensusApplication application)
    : impl_(std::make_unique<Impl>(config, application)) {
  if (!application) {
    throw std::invalid_argument("Network requires a native application");
  }

  const auto& network = config.network;
  const auto& ddos = network.ddos_protection;
  auto& settings = impl_->settings;
  settings.listen_ip = rust::String(network.listen_ip);
  settings.listen_port = network.listen_port;
  settings.network_file = rust::String(config.net_file_path().string());
  settings.max_peers = network.max_peer_count;
  settings.transaction_interval_ms = network.transaction_interval_ms;
  settings.peer_blacklist_timeout_sec = network.peer_blacklist_timeout;
  settings.disable_peer_blacklist = network.disable_peer_blacklist;
  settings.transaction_cache_size = config.transactions_pool_size;
  settings.chain_id = config.genesis.chain_id;
  settings.vote_accepting_periods = ddos.vote_accepting_periods;
  settings.vote_accepting_rounds = ddos.vote_accepting_rounds;
  settings.vote_accepting_steps = ddos.vote_accepting_steps;
  settings.sync_level_size = network.sync_level_size;
  settings.queue_limit = ddos.max_packets_queue_size;
  settings.peer_queue_limit = ddos.peer_max_packets_queue_size_limit;
  settings.peer_time_limit_us = ddos.peer_max_packets_processing_time_us.count();
  settings.peer_time_window_ms = ddos.packets_stats_time_period_ms.count();
  settings.queue_limit_time_ms = ddos.queue_limit_time.count();
  settings.disconnect_interval_ms = ddos.peer_disconnect_interval.count();
  settings.discovery_enabled = true;
  settings.public_observations = true;
  settings.advertised_ip = rust::String(network.public_ip);
  settings.ideal_peer_count = network.ideal_peer_count;
  if (const auto& metrics = network.prometheus) {
    settings.metrics_enabled = true;
    settings.metrics_address = rust::String(metrics->address);
    settings.metrics_port = metrics->listen_port;
    settings.metrics_interval_ms = metrics->polling_interval_ms;
  }
  if (const auto& rpc = network.rpc; rpc && (rpc->http_port || rpc->ws_port)) {
    auto& options = impl_->rpc_settings;
    options["address"] = rpc->address.to_string();
    options["http_port"] = rpc->http_port ? Json::Value(*rpc->http_port) : Json::Value();
    options["ws_port"] = rpc->ws_port ? Json::Value(*rpc->ws_port) : Json::Value();
    options["workers"] = rpc->threads_num;
    options["chain_id"] = Json::UInt64(config.genesis.chain_id);
    auto& account = options["address_bytes"] = Json::Value(Json::arrayValue);
    for (const auto byte : config.getFirstWallet().node_addr.asArray()) account.append(byte);
    options["gas_limit"] = Json::UInt64(config.genesis.dag.gas_limit);
    auto& taraxa = options["taraxa"];
    taraxa["protocol_version"] = TARAXA_NET_VERSION;
    taraxa["version"] = util::parse_json(kVersionJson);
    taraxa["genesis"] = enc_json(config.genesis);
    const auto& ficus = config.genesis.state.hardforks.ficus_hf;
    taraxa["ficus_activation_period"] = Json::UInt64(ficus.block_num);
    taraxa["pillar_blocks_interval"] = Json::UInt64(ficus.pillar_blocks_interval);
  }
  if (const auto& graphql = network.graphql; graphql && (graphql->http_port || graphql->ws_port)) {
    auto& options = impl_->graphql_settings;
    options["address"] = graphql->address.to_string();
    options["http_port"] = graphql->http_port ? Json::Value(*graphql->http_port) : Json::Value();
    options["ws_port"] = graphql->ws_port ? Json::Value(*graphql->ws_port) : Json::Value();
    options["workers"] = graphql->threads_num;
    options["chain_id"] = Json::UInt64(config.genesis.chain_id);
  }
  for (const auto& peer : network.trusted_nodes) {
    settings.trusted_nodes.push_back({peer.asArray()});
  }
  for (const auto& seed : network.boot_nodes) {
    const dev::Public peer_id(seed.id);
    if (std::ranges::any_of(config.wallets, [&peer_id](const auto& wallet) { return peer_id == wallet.node_pk; })) {
      continue;
    }
    LOG(impl_->info_log) << "Adding boot node:" << seed.ip << ":" << seed.port;
    settings.boot_peers.push_back(
        {peer_id.asArray(), rust::String(seed.ip), seed.port, network.trusted_nodes.contains(peer_id)});
  }

  if (!application->hostKeys()) {
    impl_->fixture_keys.reserve(config.wallets.size());
    for (const auto& wallet : config.wallets) {
      impl_->fixture_keys.push_back(wallet.node_secret);
    }
  }
}

Network::~Network() = default;

void Network::start(bool rpc_enabled, bool test_rpc, bool debug_rpc) {
  start(false, rpc_enabled, test_rpc, debug_rpc);
}

void Network::startIsolated() { start(true, false, false, false); }

void Network::start(bool isolated, bool rpc_enabled, bool test_rpc, bool debug_rpc) {
  std::lock_guard lock(impl_->mutex);
  if (impl_->host) {
    if (impl_->isolated != isolated || !impl_->host->is_running()) {
      throw std::logic_error("Network host must stop before it can start again");
    }
    return;
  }
  const auto application = impl_->application.lock();
  if (!application) {
    throw std::logic_error("Network application has expired");
  }
  const auto& host_keys = application->hostKeys();
  const auto& keys = host_keys ? host_keys->keys_ : impl_->fixture_keys;
  if (keys.empty() || dev::toPublic(keys.front()) != impl_->node_id) {
    throw std::invalid_argument("Network key does not match the configured node identity");
  }
  auto settings = impl_->settings;
  if (rpc_enabled && !impl_->graphql_settings.isNull()) {
    settings.graphql_settings = rust::String(util::to_string(impl_->graphql_settings));
  }
  if (rpc_enabled && !impl_->rpc_settings.isNull()) {
    auto options = impl_->rpc_settings;
    options["test"] = test_rpc;
    options["debug"] = debug_rpc;
    settings.rpc_settings = rust::String(util::to_string(options));
  }
  if (isolated) {
    settings.listen_ip = rust::String("127.0.0.1");
    settings.listen_port = 0;
    settings.discovery_enabled = false;
    settings.metrics_enabled = false;
  }
  settings.wallets.reserve(keys.size());
  for (const auto& key : keys) {
    settings.wallets.push_back({key.makeInsecure().asArray()});
  }
  settings.secret = keys.front().makeInsecure().asArray();
  auto owner = std::make_shared<rust::Box<rustaxa::BridgeProductionNetwork>>(
      rustaxa::start_production_network(application->service(), std::move(settings)));
  impl_->host = std::shared_ptr<const rustaxa::BridgeProductionNetwork>(owner, &**owner);
  impl_->isolated = isolated;
  if (rpc_enabled && !impl_->rpc_settings["http_port"].isNull()) {
    LOG(impl_->http_info) << "Taraxa HttpServer started at port: " << impl_->rpc_settings["http_port"].asUInt();
  }
  if (rpc_enabled && !impl_->graphql_settings["http_port"].isNull()) {
    LOG(impl_->http_info) << "Taraxa HttpServer started at port: " << impl_->graphql_settings["http_port"].asUInt();
  }
  LOG(impl_->info_log) << "Started node " << impl_->node_id << ", listening on port " << impl_->host->listen_port();
}

void Network::stop() {
  std::shared_ptr<const rustaxa::BridgeProductionNetwork> host;
  {
    std::lock_guard lock(impl_->mutex);
    host.swap(impl_->host);
  }
  if (host) {
    host->stop_and_join();
    publishObservations(*host);
  }
}

void Network::requestStop() const {
  if (const auto host = impl_->network()) host->request_stop();
}

void Network::publishObservations() {
  if (const auto host = impl_->network()) publishObservations(*host);
}

void Network::publishObservations(const rustaxa::BridgeProductionNetwork& host) {
  const auto application = impl_->application.lock();
  if (!application) return;
  std::lock_guard lock(impl_->observation_mutex);
  rust::Vec<rustaxa::ProductionNetworkObservation> observations;
  try {
    observations = host.take_observations();
  } catch (const rust::Error& error) {
    LOG(impl_->warning_log) << "Unable to read network observations: " << error.what();
    return;
  }
  for (const auto& entry : observations) {
    try {
      if (!entry.http_log.empty()) {
        if (entry.http_error) {
          LOG(impl_->http_error) << std::string(entry.http_log);
        } else {
          LOG(impl_->http_debug) << std::string(entry.http_log);
        }
        continue;
      }
      const auto& block = entry.committed_block_rlp;
      if (block.empty()) {
        application->publishTransactionObserved(
            trx_hash_t(entry.transaction_hash.data(), trx_hash_t::ConstructFromPointer));
      } else {
        application->publishDagBlockObserved(std::make_shared<DagBlock>(dev::bytes(block.begin(), block.end())));
      }
    } catch (const std::exception& error) {
      LOG(impl_->warning_log) << "Unable to publish network observation: " << error.what();
    }
  }
}

std::shared_ptr<const rustaxa::BridgeProductionNetwork> Network::nativeNetwork() const {
  auto host = impl_->network();
  if (!host || !host->is_running()) {
    throw std::logic_error("Network host is stopped");
  }
  return host;
}

bool Network::isStarted() const {
  const auto host = impl_->network();
  return host && host->is_running();
}

uint16_t Network::listenPort() const {
  const auto host = impl_->network();
  return host && host->is_running() ? host->listen_port() : 0;
}

dev::Public Network::getNodeId() const { return impl_->node_id; }

std::vector<NetworkNode> Network::getAllNodes() const {
  std::vector<NetworkNode> result;
  if (const auto host = impl_->network()) {
    const auto nodes = host->nodes();
    result.reserve(nodes.size());
    for (const auto& node : nodes) {
      result.push_back({asPublicKey(node.peer_id), std::string(node.address), node.udp_port, node.tcp_port});
    }
  }
  return result;
}

size_t Network::getPeerCount() const {
  const auto host = impl_->network();
  return host ? host->ready_peers() : 0;
}

unsigned Network::getNodeCount() const {
  const auto host = impl_->network();
  return host ? static_cast<unsigned>(host->nodes().size()) : 0;
}

Json::Value Network::getStatus() const {
  if (const auto host = impl_->network()) {
    return util::parse_json(std::string(host->network_status_json()));
  }
  Json::Value result;
  result["peers"] = Json::Value(Json::arrayValue);
  result["peer_max_pbft_round"] = Json::UInt64(1);
  result["peer_max_pbft_chain_size"] = Json::UInt64(1);
  result["peer_max_node_dag_level"] = Json::UInt64(1);
  result["peer_max_pbft_round_node_id"] = dev::Public().toString();
  result["peer_max_pbft_chain_size_node_id"] = dev::Public().toString();
  result["peer_max_node_dag_level_node_id"] = dev::Public().toString();
  return result;
}

bool Network::pbft_syncing() const {
  const auto host = impl_->network();
  return host && host->syncing();
}

uint64_t Network::syncTimeSeconds() const {
  const auto host = impl_->network();
  return host ? host->sync_time_seconds() : 0;
}

std::optional<uint64_t> Network::maxPeerChainSize() const {
  if (const auto host = impl_->network()) {
    uint64_t chain_size = 0;
    if (host->best_peer_chain_size(chain_size)) {
      return chain_size;
    }
  }
  return std::nullopt;
}

bool Network::packetQueueOverLimit() const {
  const auto host = impl_->network();
  return host && host->queued_packets() > impl_->settings.queue_limit;
}

}  // namespace taraxa
