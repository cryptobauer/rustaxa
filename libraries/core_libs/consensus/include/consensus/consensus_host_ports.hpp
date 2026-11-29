#pragma once

#include <cstdint>
#include <memory>

#include "rust/cxx.h"

namespace rustaxa {
struct HostGossipPillarVoteRequest;
struct HostGossipDagBlockRequest;
struct HostGossipVoteBundleRequest;
struct HostGossipVoteRequest;
struct HostConsensusObservationReport;
struct HostConsensusObservationRequest;
struct HostMaliciousPeerRequest;
struct HostSignReport;
struct HostSignRequest;
struct HostTransportReport;
struct HostTransportStatus;
struct HostWaitReport;
struct HostWaitRequest;
}  // namespace rustaxa

namespace taraxa {

class ConsensusApplication;
class HostNodeKeys;
struct FullNodeConfig;
class Network;

/**
 * Existing host-process bridge handle used by the native consensus runner.
 *
 * The port owns monotonic-clock and condition-variable process mechanics plus
 * a private public-observer executor. Sharing this one CXX handle does not
 * merge their state: every operation echoes its native effect identity, stop
 * wakes active waits, and observation remains best-effort. No protocol phase, queue,
 * timer cursor, DAG state, or public-event ordering cursor is retained here.
 */
class ConsensusProcessPort final {
 public:
  /** Constructs clock/wait mechanics only for focused host-process tests. */
  ConsensusProcessPort();
  explicit ConsensusProcessPort(std::shared_ptr<ConsensusApplication> application);
  ~ConsensusProcessPort();

  ConsensusProcessPort(const ConsensusProcessPort&) = delete;
  ConsensusProcessPort(ConsensusProcessPort&&) = delete;
  ConsensusProcessPort& operator=(const ConsensusProcessPort&) = delete;
  ConsensusProcessPort& operator=(ConsensusProcessPort&&) = delete;

  rustaxa::HostWaitReport consensusWait(const rustaxa::HostWaitRequest& request) const;
  bool consensusStopRequested(uint64_t generation) const;
  uint64_t consensusNowMillis() const;
  uint64_t consensusUnixTimeSeconds() const;
  /** Publishes one best-effort post-commit public observation. */
  rustaxa::HostConsensusObservationReport consensusObserve(
      const rustaxa::HostConsensusObservationRequest& request) const;

 private:
  friend class ConsensusProcess;
  class Impl;
  std::unique_ptr<Impl> impl_;
};

/**
 * Signs a digest with the configured node key at the requested wallet index.
 * The report identifies the effect and contains the signature or an error.
 */
class ConsensusSignerPort final {
 public:
  explicit ConsensusSignerPort(const FullNodeConfig& config, std::shared_ptr<const HostNodeKeys> host_keys = {});
  ~ConsensusSignerPort();

  ConsensusSignerPort(const ConsensusSignerPort&) = delete;
  ConsensusSignerPort(ConsensusSignerPort&&) = delete;
  ConsensusSignerPort& operator=(const ConsensusSignerPort&) = delete;
  ConsensusSignerPort& operator=(ConsensusSignerPort&&) = delete;

  rustaxa::HostSignReport consensusSignDigest(const rustaxa::HostSignRequest& request) const;

 private:
  class Impl;
  std::unique_ptr<Impl> impl_;
};

/**
 * Physical tarcap leaf for canonical native consensus egress.
 *
 * The port may decode canonical payloads only to satisfy the existing network
 * packet API. It owns no routing policy, peer selection, rebroadcast counters,
 * consensus queues, or protocol state. An unavailable network is reported as
 * an exact failed effect.
 */
class ConsensusTransportPort final {
 public:
  ConsensusTransportPort();
  ~ConsensusTransportPort();

  ConsensusTransportPort(const ConsensusTransportPort&) = delete;
  ConsensusTransportPort(ConsensusTransportPort&&) = delete;
  ConsensusTransportPort& operator=(const ConsensusTransportPort&) = delete;
  ConsensusTransportPort& operator=(ConsensusTransportPort&&) = delete;

  rustaxa::HostTransportReport consensusGossipVote(const rustaxa::HostGossipVoteRequest& request) const;
  rustaxa::HostTransportReport consensusGossipVoteBundle(const rustaxa::HostGossipVoteBundleRequest& request) const;
  rustaxa::HostTransportReport consensusGossipPillarVote(const rustaxa::HostGossipPillarVoteRequest& request) const;
  rustaxa::HostTransportReport consensusGossipDagBlock(const rustaxa::HostGossipDagBlockRequest& request) const;
  rustaxa::HostTransportStatus consensusTransportStatus() const;
  rustaxa::HostTransportReport consensusReportMaliciousPeer(const rustaxa::HostMaliciousPeerRequest& request) const;

 private:
  friend class ConsensusProcess;
  class Impl;
  std::unique_ptr<Impl> impl_;
};

/**
 * App-owned process shell for the production Rust consensus scheduler.
 *
 * This type owns one worker thread plus the exact host ports above. It
 * contains no PBFT actions, phases, manager references, protocol mirrors, or
 * materialized-object caches. Stop is interruptible, idempotent, and joins the
 * worker without holding the worker-state mutex. Concurrent lifecycle calls
 * are linearized so a start cannot overwrite a joinable worker or lose a stop.
 */
class ConsensusProcess final {
 public:
  ConsensusProcess(std::shared_ptr<ConsensusApplication> application, const FullNodeConfig& config);
  ~ConsensusProcess();

  ConsensusProcess(const ConsensusProcess&) = delete;
  ConsensusProcess(ConsensusProcess&&) = delete;
  ConsensusProcess& operator=(const ConsensusProcess&) = delete;
  ConsensusProcess& operator=(ConsensusProcess&&) = delete;

  /** Attaches the non-owning physical transport used by subsequent effects. */
  void attachNetwork(std::weak_ptr<Network> network);
  /** Starts one blocking native runner thread; concurrent starts are linearized and idempotent. */
  void start();
  /** Requests stop and joins the worker; concurrent lifecycle transitions are linearized. */
  void stop() noexcept;
  bool completed() const;

 private:
  class Impl;
  std::unique_ptr<Impl> impl_;
};

}  // namespace taraxa
