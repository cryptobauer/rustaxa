#pragma once

#include <span>

#include "configuration_fixture.hpp"

#include <iostream>
#include <iterator>
#include <set>
#include <utility>

#include "app/app.hpp"
#include "app/production_consensus_application.hpp"
#include "cli/config.hpp"
#include "cli/tools.hpp"
#include "common/jsoncpp.hpp"
#include "consensus/consensus_application.hpp"
#include "consensus/consensus_host_ports.hpp"
#include "libdevcore/CommonJS.h"
#include "libdevcrypto/Common.h"
#include "network/network.hpp"
#include "plugin/light.hpp"
#include "plugin/rpc.hpp"
#include "rustaxa-config/src/lib.rs.h"
#include "rustaxa-bridge/src/application_host_ffi.rs.h"
#include "rustaxa-bridge/src/production_ffi.rs.h"

namespace node_configuration_test {

inline Json::Value public_host_settings(const taraxa::FullNodeConfig& node) {
  Json::Value result;
  result["data_path"] = node.data_path.string();
  result["network_path"] = node.net_file_path().string();
  result["log_path"] = node.log_path.string();
  const auto& network = node.network;
  auto& transport = result["network"];
  transport["listen_ip"] = network.listen_ip;
  transport["public_ip"] = network.public_ip;
  transport["listen_port"] = network.listen_port;
  transport["ideal_peer_count"] = network.ideal_peer_count;
  transport["max_peer_count"] = network.max_peer_count;
  transport["transaction_interval_ms"] = network.transaction_interval_ms;
  transport["num_threads"] = network.num_threads;
  transport["packets_processing_threads"] = network.packets_processing_threads;
  transport["peer_blacklist_timeout"] = network.peer_blacklist_timeout;
  transport["disable_peer_blacklist"] = network.disable_peer_blacklist;
  transport["boot_nodes"] = Json::Value(Json::arrayValue);
  for (const auto& peer : network.boot_nodes) {
    Json::Value parsed;
    parsed["id"] = peer.id;
    parsed["ip"] = peer.ip;
    parsed["port"] = peer.port;
    transport["boot_nodes"].append(std::move(parsed));
  }
  transport["priority_nodes"] = Json::Value(Json::arrayValue);
  std::set<std::string> priority;
  for (const auto& peer : network.trusted_nodes) priority.insert(peer.toString());
  for (const auto& peer : priority) transport["priority_nodes"].append(peer);
  const auto& ddos = network.ddos_protection;
  auto& protection = transport["ddos_protection"];
  protection["vote_accepting_periods"] = Json::UInt64(ddos.vote_accepting_periods);
  protection["vote_accepting_rounds"] = Json::UInt64(ddos.vote_accepting_rounds);
  protection["vote_accepting_steps"] = Json::UInt64(ddos.vote_accepting_steps);
  protection["log_packets_stats"] = ddos.log_packets_stats;
  protection["packets_stats_time_period_ms"] = Json::Int64(ddos.packets_stats_time_period_ms.count());
  protection["peer_max_packets_processing_time_us"] = Json::Int64(ddos.peer_max_packets_processing_time_us.count());
  protection["peer_max_packets_queue_size_limit"] = Json::UInt64(ddos.peer_max_packets_queue_size_limit);
  protection["max_packets_queue_size"] = Json::UInt64(ddos.max_packets_queue_size);
  protection["queue_limit_time"] = Json::Int64(ddos.queue_limit_time.count());
  protection["peer_disconnect_interval"] = Json::Int64(ddos.peer_disconnect_interval.count());
  const auto endpoint = [](const std::optional<taraxa::ConnectionConfig>& config) {
    Json::Value result;
    if (config) {
      result["address"] = config->address.to_string();
      result["threads_num"] = config->threads_num;
      if (config->http_port) result["http_port"] = *config->http_port;
      if (config->ws_port) result["ws_port"] = *config->ws_port;
    }
    return result;
  };
  transport["rpc"] = endpoint(network.rpc);
  transport["graphql"] = endpoint(network.graphql);
  if (network.prometheus) {
    auto& metrics = transport["prometheus"];
    metrics["address"] = network.prometheus->address;
    metrics["listen_port"] = network.prometheus->listen_port;
    metrics["polling_interval_ms"] = network.prometheus->polling_interval_ms;
  }
  result["logging"] = Json::Value(Json::arrayValue);
  for (const auto& logging : node.log_configs) {
    Json::Value profile;
    profile["name"] = logging.name;
    profile["verbosity"] = logging.verbosity;
    for (const auto& [name, verbosity] : logging.channels) profile["channels"][name] = verbosity;
    for (const auto& output : logging.outputs) {
      Json::Value sink;
      sink["type"] = output.type;
      sink["format"] = output.format;
      if (output.type == "file") {
        sink["target"] = output.target;
        sink["file_name"] = output.file_name;
        sink["rotation_size"] = Json::UInt64(output.rotation_size);
        sink["time_based_rotation"] = output.time_based_rotation;
        sink["max_size"] = Json::UInt64(output.max_size);
      }
      profile["outputs"].append(std::move(sink));
    }
    result["logging"].append(std::move(profile));
  }
  return result;
}

// Run on a disposable copy. The legacy CLI can rewrite its inputs.
inline void describe_selected_config() {
  const char* arguments[] = {
      "production_owner_tests", "--config",   "config.json", "--wallet", "wallet.json", "--genesis",
      "genesis.json",           "--data-dir", "data"};
  taraxa::cli::Config cli;
  cli.parseCommandLine(std::size(arguments), arguments);
  const auto node = cli.getNodeConfiguration();
  const auto snapshot =
      rustaxa::production_fixture_disk_step(taraxa::selectFixtureConfig(cli), nullptr,
                                            {rustaxa::AppFixtureDiskStep::DescribeSelectedConfig, {}, {}, 0, false});
  Json::Value result;
  result["bootstrap"] = std::string(snapshot.message);
  result["host"] = public_host_settings(node);
  result["host"]["final_chain_cache_in_blocks"] = node.final_chain_cache_in_blocks;
  result["host"]["propose_pbft_gas_limit"] = Json::UInt64(node.propose_pbft_gas_limit);
  result["host"]["db_snapshot_each_n_pbft_block"] = node.db_config.db_snapshot_each_n_pbft_block;
  result["host"]["db_max_snapshots"] = node.db_config.db_max_snapshots;
  result["host"]["db_max_open_files"] = node.db_config.db_max_open_files;
  result["genesis_rlp"] = dev::toHex(node.genesis.rlp());
  result["storage_genesis_hash"] = node.genesis.genesisHash().toString();
  result["dag_genesis_hash"] = node.genesis.dag_genesis_block.getHash().toString();
  result["hardforks"] = enc_json(node.genesis.state.hardforks);
  result["transaction_max_gas"] = Json::UInt64(node.genesis.state.hardforks.soleirolia_hf.trx_max_gas_limit);
  result["transaction_min_gas_price"] = Json::UInt64(node.genesis.state.hardforks.soleirolia_hf.trx_min_gas_price);
  result["plugins"] = Json::Value(Json::arrayValue);
  for (const auto& name : cli.getEnabledPlugins()) result["plugins"].append(name);
  std::cout << taraxa::util::to_string(result) << '\n';
}

inline void describe_selected_toml_host() {
  std::vector<std::string> arguments{
      "production_owner_tests", "--config",   "config.toml", "--wallet", "wallet.json", "--genesis",
      "genesis.json",           "--data-dir", "data"};
  std::vector<char*> argv;
  for (auto& argument : arguments) argv.push_back(argument.data());
  auto app = std::make_shared<taraxa::App>();
  taraxa::cli::Config plugin_options;
  app->registerPlugin<taraxa::plugin::Rpc>(plugin_options);
  auto selected = taraxa::selectExistingTomlNode(argv.size(), argv.data());
  taraxa::initializeExistingTomlNode(*app, *selected);
  auto host = public_host_settings(app->getConfig());
  const auto& retained = selected->fixture_node_settings();
  host["final_chain_cache_in_blocks"] = retained.final_chain_cache_in_blocks;
  host["propose_pbft_gas_limit"] = Json::UInt64(retained.propose_pbft_gas_limit);
  host["db_snapshot_each_n_pbft_block"] = retained.db_snapshot_each_n_pbft_block;
  host["db_max_snapshots"] = retained.db_max_snapshots;
  host["db_max_open_files"] = retained.db_max_open_files;
  const auto& logging = selected->host_settings().logging;
  host["log_path"] = std::string(logging.log_path);
  for (const auto& active : logging.profiles) {
    Json::Value profile;
    profile["name"] = std::string(active.name);
    profile["verbosity"] = active.verbosity;
    for (const auto& channel : active.channels) profile["channels"][std::string(channel.name)] = channel.verbosity;
    for (const auto& output : active.sinks) {
      Json::Value sink;
      sink["type"] = output.file ? "file" : "console";
      sink["format"] = std::string(output.format);
      if (output.file) {
        sink["target"] = std::string(logging.log_path);
        sink["file_name"] = std::string(output.file_name);
        sink["rotation_size"] = Json::UInt64(output.rotation_size);
        sink["time_based_rotation"] = std::string(output.time_based_rotation);
        sink["max_size"] = Json::UInt64(output.max_size);
      }
      profile["outputs"].append(std::move(sink));
    }
    host["logging"].append(std::move(profile));
  }
  std::cout << taraxa::util::to_string(host) << '\n';
}

inline void describe_genesis() {
  auto document = taraxa::util::readJsonFromFile("genesis.json");
  const auto chain = static_cast<taraxa::cli::Config::ChainIdType>(document["chain_id"].asUInt());
  document["hardforks"] = taraxa::cli::tools::getGenesis(chain)["hardforks"];
  taraxa::GenesisConfig genesis;
  dec_json(document, genesis);
  Json::Value result;
  result["genesis_rlp"] = dev::toHex(genesis.rlp());
  result["storage_genesis_hash"] = genesis.genesisHash().toString();
  result["dag_genesis_hash"] = genesis.dag_genesis_block.getHash().toString();
  result["hardforks"] = enc_json(genesis.state.hardforks);
  result["signature_valid"] = genesis.dag_genesis_block.verifySig();
  try {
    genesis.validate();
    result["schedule_valid"] = true;
  } catch (const std::exception& error) {
    result["schedule_valid"] = false;
    result["validation_error"] = error.what();
  }
  std::cout << taraxa::util::to_string(result) << '\n';
}

inline void describe_services(int argc, char** argv) {
  auto app = std::make_shared<taraxa::App>();
  taraxa::cli::Config cli;
  app->registerPlugin<taraxa::plugin::Rpc>(cli);
  app->registerPlugin<taraxa::plugin::Light>(cli);
  Json::Value result;
  if (std::ranges::any_of(std::span(argv, static_cast<size_t>(argc)),
                          [](const char* value) { return std::string_view(value).ends_with(".toml"); })) {
    taraxa::initializeExistingTomlNode(*app, *taraxa::selectExistingTomlNode(argc, argv));
  } else {
    std::vector<const char*> arguments(argv, argv + argc);
    cli.parseCommandLine(argc, arguments.data(), app->registeredPlugins());
    const auto selection = taraxa::selectFixtureConfig(cli);
    const auto& bootstrap = selection->native_bootstrap();
    result["bootstrap_light"] = bootstrap.pbft_config.is_light_node;
    result["gas_pricer_light"] = bootstrap.gas_pricer_config.is_light_node;
    result["bootstrap_history"] = Json::UInt64(bootstrap.pbft_config.light_node_history);
    for (const auto& name : cli.getEnabledPlugins()) app->enablePlugin(name);
    taraxa::initializeFixtureApp(*app, cli);
  }
  result["light"] = app->getConfig().is_light_node;
  result["history"] = Json::UInt64(app->getConfig().light_node_history);
  std::cout << taraxa::util::to_string(result) << '\n';
}

inline void describe_toml_wallets(int argc, char** argv) {
  auto app = std::make_shared<taraxa::App>();
  taraxa::cli::Config plugin_options;
  app->registerPlugin<taraxa::plugin::Rpc>(plugin_options);
  taraxa::initializeExistingTomlNode(*app, *taraxa::selectExistingTomlNode(argc, argv));
  const auto& config = app->getConfig();
  taraxa::ConsensusSignerPort signer(config, app->getConsensusApplication()->hostKeys());
  rustaxa::HostSignRequest request{};
  request.digest.fill(42);
  const dev::h256 digest(request.digest.data(), dev::h256::ConstructFromPointer);
  Json::Value result;
  result["peer_id"] = app->getNetwork()->getNodeId().toString();
  result["wallets"] = Json::Value(Json::arrayValue);
  bool settings_hold_keys = false;
  for (size_t index = 0; index < config.wallets.size(); ++index) {
    const auto& wallet = config.wallets[index];
    settings_hold_keys |= bool(wallet.node_secret) || bool(wallet.vrf_secret);
    request.wallet_index = index;
    const auto signed_digest = signer.consensusSignDigest(request);
    if (!signed_digest.succeeded || signed_digest.signature.size() != 65) {
      throw std::runtime_error("HOST_SIGNING_TEST_FAILED");
    }
    const dev::Signature signature(signed_digest.signature.data(), dev::Signature::ConstructFromPointer);
    Json::Value identity;
    identity["index"] = Json::UInt64(index);
    identity["address"] = wallet.node_addr.toString();
    identity["node_public_key"] = wallet.node_pk.toString();
    identity["vrf_public_key"] = wallet.vrf_pk.toString();
    identity["signature"] = signature.toString();
    identity["recovered_key"] = dev::recover(signature, digest).toString();
    result["wallets"].append(std::move(identity));
  }
  request.wallet_index = config.wallets.size();
  result["rejects_out_of_range_index"] = !signer.consensusSignDigest(request).succeeded;
  result["settings_hold_keys"] = settings_hold_keys;
  std::cout << taraxa::util::to_string(result) << '\n';
}
}  // namespace node_configuration_test
