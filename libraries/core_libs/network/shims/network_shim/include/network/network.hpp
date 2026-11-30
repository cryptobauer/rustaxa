#pragma once

#include <memory>
#include <optional>
#include <string>
#include <vector>

#include "common/types.hpp"

namespace Json {
class Value;
}

namespace rustaxa {
struct BridgeProductionNetwork;
}

namespace taraxa {

namespace metrics {
class JsonRpcMetrics;
}

class ConsensusApplication;
struct FullNodeConfig;
using SharedConsensusApplication = std::shared_ptr<ConsensusApplication>;

/** Public endpoint of a node in the native discovery table. */
struct NetworkNode {
  dev::Public peer_id;
  std::string address;
  uint16_t udp_port;
  uint16_t tcp_port;
};

/** Owns the native network host and exposes its public status to C++ clients. */
class Network {
 public:
  /** Copies the host settings. The application must be available at startup. */
  Network(const FullNodeConfig& config, SharedConsensusApplication application);
  ~Network();

  Network(const Network&) = delete;
  Network& operator=(const Network&) = delete;

  /** Binds and starts the host. A startup error leaves the host stopped. */
  void start(bool rpc_enabled = false, bool test_rpc = false, bool debug_rpc = false);
  /** Starts a loopback-only host on an available port for a local fixture. */
  void startIsolated();
  /** Cancels network I/O while the scheduler still borrows the host. */
  void requestStop() const;
  /** Stops and joins network work. App calls this after stopping consensus. */
  void stop();
  /** Requests confirmed public notifications without invoking packet callbacks. */
  void publishObservations();

  /** Returns shared ownership of the running host. */
  std::shared_ptr<const rustaxa::BridgeProductionNetwork> nativeNetwork() const;

  /** Returns a reporter bound to the running host without extending its lifetime. */
  std::shared_ptr<metrics::JsonRpcMetrics> rpcMetrics() const;

  /** Reports whether the host worker is running. */
  bool isStarted() const;
  /** Returns the bound TCP port, or zero if the host has stopped. */
  uint16_t listenPort() const;
  /** Returns the node's configured network public key. */
  dev::Public getNodeId() const;

  /** Returns snapshots of the native discovery table and ready peer count. */
  std::vector<NetworkNode> getAllNodes() const;
  size_t getPeerCount() const;
  unsigned getNodeCount() const;
  /** Returns the test RPC's peer status and local sync source. */
  Json::Value getStatus() const;

  /** Returns the active PBFT sync state and its elapsed time in seconds. */
  bool pbft_syncing() const;
  uint64_t syncTimeSeconds() const;
  /** Returns the chain size of the native sync candidate, if one is available. */
  std::optional<uint64_t> maxPeerChainSize() const;
  /** Reports whether native queued packets exceed the configured limit. */
  bool packetQueueOverLimit() const;

 private:
  void start(bool isolated, bool rpc_enabled, bool test_rpc, bool debug_rpc);
  void publishObservations(const rustaxa::BridgeProductionNetwork& host);
  struct Impl;
  std::unique_ptr<Impl> impl_;
};

}  // namespace taraxa
