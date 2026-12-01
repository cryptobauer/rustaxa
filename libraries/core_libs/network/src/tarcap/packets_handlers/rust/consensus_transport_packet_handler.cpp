#include "network/tarcap/packets_handlers/rust/consensus_transport_packet_handler.hpp"

#include <stdexcept>

#include "libp2p/Session.h"
#include "network/tarcap/packets/latest/get_pbft_sync_packet.hpp"
#include "network/tarcap/taraxa_peer.hpp"

namespace taraxa::network::tarcap {
namespace {

constexpr uint32_t kPendingDagTransportLane = 0;
constexpr uint8_t kEffectSendPacket = 0;
constexpr uint8_t kEffectMarkPeerKnown = 2;
constexpr uint8_t kEffectRequestSync = 3;
constexpr uint8_t kEffectReportPeer = 4;
constexpr uint8_t kEffectDisconnectPeer = 5;
constexpr uint8_t kObjectPbftVote = 0;
constexpr uint8_t kObjectPbftBlock = 1;
constexpr uint8_t kObjectTransaction = 2;
constexpr uint8_t kObjectDagBlock = 3;
constexpr uint8_t kObjectPillarVote = 5;
constexpr uint8_t kSyncPbftChain = 0;
constexpr uint8_t kSyncPbftNextVotes = 1;
constexpr uint32_t kPacketDagBlock = 5;
constexpr uint8_t kNetworkStatusPlanStatusNoEligiblePeer = 2;
constexpr uint8_t kNetworkStatusPlanStatusSyncNotNeeded = 3;
constexpr uint8_t kNetworkPbftSyncStopReasonTransportFailed = 4;

uint64_t monotonicMilliseconds() {
  return std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now().time_since_epoch())
      .count();
}

network::ConsensusPeerCandidate toPeerCandidate(const std::shared_ptr<TaraxaPeer>& peer) {
  return {peer->getId().asArray(),
          peer->pbft_chain_size_.load(),
          peer->dag_level_.load(),
          peer->peer_light_node.load(),
          peer->peer_light_node_history.load(),
          peer->peer_dag_synced_.load(),
          peer->peer_dag_syncing_.load(),
          peer->dagSyncingAllowed()};
}

}  // namespace

ConsensusTransportExecutionResult executePbftSyncTransportRequest(const ConsensusTransportEffect& effect,
                                                                  const PbftSyncStartOutcome& started,
                                                                  const PbftSyncStopExecutor& stop_sync,
                                                                  const ConsensusTransportExecutor& transport) {
  const auto rollback = [&]() {
    if (started.started && stop_sync) {
      (void)stop_sync(started.generation, started.peer_id, kNetworkPbftSyncStopReasonTransportFailed);
    }
  };
  const auto expected_payload = encodePacketRlp(GetPbftSyncPacket{started.request_period});
  if (!started.started || started.peer_id != effect.peer_id || started.request_period != effect.sync_start ||
      effect.payload_bytes != expected_payload) {
    rollback();
    return {false, "PBFT sync effect disagrees with its native generation"};
  }
  if (!transport.execute) {
    rollback();
    return {false, "PBFT sync transport executor is unavailable"};
  }
  try {
    auto result = transport.execute(effect);
    if (!result.success) {
      rollback();
    }
    return result;
  } catch (const std::exception& error) {
    rollback();
    return {false, error.what()};
  } catch (...) {
    rollback();
    return {false, "PBFT sync transport executor failed"};
  }
}

RustConsensusTransportPacketHandler::RustConsensusTransportPacketHandler(
    const FullNodeConfig& conf, std::shared_ptr<PeersState> peers_state,
    std::shared_ptr<TimePeriodPacketsStats> packets_stats, net::ConsensusQueryClient consensus_query,
    network::ConsensusLiveStatusProvider consensus_status, network::ConsensusNetworkApiShared consensus_network_api,
    const addr_t& node_addr, const std::string& log_channel)
    : PacketHandler(conf, std::move(peers_state), std::move(packets_stats), node_addr, log_channel),
      pbft_chain_(std::move(consensus_query)),
      consensus_status_(std::move(consensus_status)),
      rust_consensus_network_api_(std::move(consensus_network_api)) {
  if (!rust_consensus_network_api_) {
    throw std::invalid_argument("Rust consensus transport handler requires the application network API");
  }
}

RustConsensusTransportPacketHandler::~RustConsensusTransportPacketHandler() = default;

void RustConsensusTransportPacketHandler::startSyncingPbft() {
  const auto consensus_status = consensus_status_();
  network::PbftSyncStartRequest request{};
  request.start = true;
  request.now_ms = monotonicMilliseconds();
  request.local_pbft_synced_period = consensus_status.syncing_period;
  request.local_pbft_chain_size = net::consensusPbftProgress(pbft_chain_).finalized_period;
  for (const auto& [peer_id, peer] : peers_state_->getAllPeers()) {
    auto candidate = toPeerCandidate(peer);
    candidate.peer_id = peer_id.asArray();
    request.candidates.push_back(std::move(candidate));
  }

  const auto outcome = rust_consensus_network_api_->beginPbftSync(request);
  if (!outcome.started) {
    if (outcome.status == kNetworkStatusPlanStatusNoEligiblePeer) {
      LOG(log_nf_) << "Restarting syncing PBFT not possible since no connected peers";
    } else if (outcome.status == kNetworkStatusPlanStatusSyncNotNeeded) {
      LOG(log_nf_) << "Restarting syncing PBFT not needed since our pbft chain size: "
                   << request.local_pbft_synced_period << "(" << request.local_pbft_chain_size
                   << ") is greater or equal than max node pbft chain size:" << outcome.peer_pbft_chain_size;
    } else {
      LOG(log_dg_) << "startSyncingPbft skipped with status " << static_cast<uint32_t>(outcome.status) << ", error "
                   << outcome.error_code;
    }
    return;
  }

  const auto selected_peer =
      peers_state_->getPeer(dev::p2p::NodeID(outcome.peer_id.data(), dev::p2p::NodeID::ConstructFromPointer));
  if (!selected_peer) {
    rust_consensus_network_api_->stopPbftSync(outcome.generation, outcome.peer_id,
                                              kNetworkPbftSyncStopReasonTransportFailed);
    return;
  }
  if (selected_peer->dagSyncingAllowed()) {
    selected_peer->peer_dag_synced_ = false;
  }
  if (outcome.request_period <= selected_peer->pbft_chain_size_ && syncPeerPbft(outcome.request_period)) {
    return;
  }
  rust_consensus_network_api_->stopPbftSync(outcome.generation, outcome.peer_id,
                                            kNetworkPbftSyncStopReasonTransportFailed);
}

bool RustConsensusTransportPacketHandler::syncPeerPbft(PbftPeriod request_period, std::optional<uint64_t> session_id) {
  const auto sync = rust_consensus_network_api_->pbftSyncStatus(monotonicMilliseconds());
  if (!sync.active || !sync.has_peer) {
    LOG(log_er_) << "Unable to send GetPbftSyncPacket. No syncing peer set.";
    return false;
  }
  const auto syncing_peer =
      peers_state_->getPeer(dev::p2p::NodeID(sync.peer_id.data(), dev::p2p::NodeID::ConstructFromPointer));
  if (!syncing_peer || request_period > syncing_peer->pbft_chain_size_) {
    LOG(log_wr_) << "Unable to send GetPbftSyncPacket for period " << request_period;
    return false;
  }
  auto encoded = encodePacketRlp(GetPbftSyncPacket{request_period});
  return session_id ? sendToSession(syncing_peer->getId(), *session_id, SubprotocolPacketType::kGetPbftSyncPacket,
                                    std::move(encoded))
                    : sealAndSend(syncing_peer->getId(), SubprotocolPacketType::kGetPbftSyncPacket, std::move(encoded));
}

void RustConsensusTransportPacketHandler::requestPendingDagBlocks(std::shared_ptr<TaraxaPeer> peer,
                                                                  std::optional<uint64_t> session_id) {
  std::vector<network::ConsensusPeerCandidate> candidates;
  if (peer) {
    candidates.push_back(toPeerCandidate(peer));
  } else {
    for (const auto& entry : peers_state_->getAllPeers()) {
      candidates.push_back(toPeerCandidate(entry.second));
    }
  }
  if (candidates.empty()) {
    return;
  }

  const auto outcome = rust_consensus_network_api_->requestPendingDagBlocks(
      kPendingDagTransportLane, consensus_status_().syncing_period, candidates,
      network::PendingDagBlocksExecutor{[this, peer, session_id](const auto& peer_id, const auto& payload,
                                                                 uint64_t period) {
        const auto target =
            peers_state_->getPeer(dev::p2p::NodeID(peer_id.data(), dev::p2p::NodeID::ConstructFromPointer));
        if (!target || (session_id && target != peer)) {
          return false;
        }
        if (!target->reserveDagSyncRequest(period)) {
          return false;
        }
        auto encoded = dev::bytes(payload.begin(), payload.end());
        const auto sent =
            session_id ? sendToSession(target->getId(), *session_id, SubprotocolPacketType::kGetDagSyncPacket,
                                       std::move(encoded))
                       : sealAndSend(target->getId(), SubprotocolPacketType::kGetDagSyncPacket, std::move(encoded));
        if (!sent) {
          target->completeDagSyncRequest(period);
        }
        return sent;
      }});
  if (outcome.queued_effect_count == 0) {
    LOG(log_dg_) << "Native pending-DAG request skipped: " << outcome.error_code;
  }
}

bool RustConsensusTransportPacketHandler::sendToSession(const dev::p2p::NodeID& node_id, uint64_t session_id,
                                                        SubprotocolPacketType packet_type, dev::bytes&& payload) {
  const auto connection = peers_state_->readySessionConnection(node_id, session_id);
  if (!connection) {
    return false;
  }
  const auto begin = std::chrono::steady_clock::now();
  const auto size = payload.size();
  const auto record_stats = kConf.network.ddos_protection.log_packets_stats;
  connection->send(TARAXA_CAPABILITY_NAME, packet_type, std::move(payload),
                   [stats = packets_stats_, record_stats, begin, size, node_id, packet_type] {
                     if (record_stats) {
                       const auto elapsed = std::chrono::duration_cast<std::chrono::microseconds>(
                           std::chrono::steady_clock::now() - begin);
                       stats->addSentPacket(convertPacketTypeToString(packet_type), node_id,
                                            PacketStats{1, size, elapsed, std::chrono::microseconds{0}});
                     }
                   });
  return true;
}

network::ConsensusTransportExecutor RustConsensusTransportPacketHandler::consensusTransportExecutor(
    std::shared_ptr<TaraxaPeer> source, uint64_t session_id) {
  return {[this, source = std::move(source),
           session_id](const network::ConsensusTransportEffect& effect) -> network::ConsensusTransportExecutionResult {
    try {
      const auto peer_id = dev::p2p::NodeID(effect.peer_id.data(), dev::p2p::NodeID::ConstructFromPointer);
      if (source && peer_id != source->getId()) {
        return {false, "Effect outside its request session"};
      }
      if (effect.kind == kEffectRequestSync && effect.sync_kind == kSyncPbftChain) {
        const auto peer = peers_state_->getPeer(peer_id);
        if (!peer || (source && peer != source)) {
          throw std::runtime_error("PBFT sync target peer disconnected");
        }
        const auto consensus_status = consensus_status_();
        network::PbftSyncStartRequest request{};
        request.start = true;
        request.now_ms = monotonicMilliseconds();
        request.local_pbft_synced_period = consensus_status.syncing_period;
        request.local_pbft_chain_size = net::consensusPbftProgress(pbft_chain_).finalized_period;
        request.candidates.push_back(toPeerCandidate(peer));
        const auto outcome = rust_consensus_network_api_->beginPbftSync(request);
        const auto execution = executePbftSyncTransportRequest(
            effect, outcome,
            [this](uint64_t generation, const std::array<uint8_t, 64>& selected_peer, uint8_t reason) {
              return rust_consensus_network_api_->stopPbftSync(generation, selected_peer, reason);
            },
            {[this, peer, peer_id, source, session_id](const network::ConsensusTransportEffect& request_effect) {
              if (peer->dagSyncingAllowed()) {
                peer->peer_dag_synced_ = false;
              }
              auto encoded = dev::bytes(request_effect.payload_bytes.begin(), request_effect.payload_bytes.end());
              const auto sent =
                  source ? sendToSession(peer_id, session_id, SubprotocolPacketType::kGetPbftSyncPacket,
                                         std::move(encoded))
                         : sealAndSend(peer_id, SubprotocolPacketType::kGetPbftSyncPacket, std::move(encoded));
              return network::ConsensusTransportExecutionResult{sent, sent ? "" : "PBFT sync request transport failed"};
            }});
        if (!execution.success) {
          throw std::runtime_error(execution.diagnostic.empty() ? "PBFT sync request transport failed"
                                                                : execution.diagnostic);
        }
      } else if (effect.kind == kEffectRequestSync && effect.sync_kind == kSyncPbftNextVotes) {
        auto encoded = dev::bytes(effect.payload_bytes.begin(), effect.payload_bytes.end());
        const auto sent =
            !encoded.empty() &&
            (source ? sendToSession(peer_id, session_id, SubprotocolPacketType::kGetNextVotesSyncPacket,
                                    std::move(encoded))
                    : sealAndSend(peer_id, SubprotocolPacketType::kGetNextVotesSyncPacket, std::move(encoded)));
        if (!sent) {
          throw std::runtime_error("PBFT next-votes sync request transport failed");
        }
      } else if (effect.kind == kEffectMarkPeerKnown) {
        if (const auto peer = peers_state_->getPeer(peer_id); peer && (!source || source == peer)) {
          if (effect.object_kind == kObjectPbftVote) {
            peer->markPbftVoteAsKnown(vote_hash_t(effect.object_hash.data(), vote_hash_t::ConstructFromPointer));
          } else if (effect.object_kind == kObjectPbftBlock) {
            peer->markPbftBlockAsKnown(blk_hash_t(effect.object_hash.data(), blk_hash_t::ConstructFromPointer));
          } else if (effect.object_kind == kObjectTransaction) {
            peer->markTransactionAsKnown(trx_hash_t(effect.object_hash.data(), trx_hash_t::ConstructFromPointer));
          } else if (effect.object_kind == kObjectDagBlock) {
            peer->markDagBlockAsKnown(blk_hash_t(effect.object_hash.data(), blk_hash_t::ConstructFromPointer));
          } else if (effect.object_kind == kObjectPillarVote) {
            peer->markPillarVoteAsKnown(vote_hash_t(effect.object_hash.data(), vote_hash_t::ConstructFromPointer));
          } else {
            throw std::runtime_error("Unsupported consensus known-object effect");
          }
        }
      } else if (effect.kind == kEffectDisconnectPeer) {
        if (source) {
          if (!peers_state_->disconnectSession(peer_id, session_id, dev::p2p::UserReason, false)) {
            return {false, "Disconnect session is obsolete"};
          }
        } else {
          disconnect(peer_id, dev::p2p::UserReason);
        }
      } else if (effect.kind == kEffectReportPeer) {
        if (source) {
          if (!peers_state_->markSessionMalicious(peer_id, session_id)) {
            return {false, "Report session is obsolete"};
          }
        } else {
          peers_state_->set_peer_malicious(peer_id);
        }
        LOG(log_wr_) << "Native consensus network reported peer " << peer_id << ", reason "
                     << static_cast<uint32_t>(effect.reason_code);
      } else if (effect.kind == kEffectSendPacket) {
        const auto packet_type = static_cast<SubprotocolPacketType>(effect.packet_kind);
        const auto send = [&] {
          auto encoded = dev::bytes(effect.payload_bytes.begin(), effect.payload_bytes.end());
          return source ? sendToSession(peer_id, session_id, packet_type, std::move(encoded))
                        : sealAndSend(peer_id, packet_type, std::move(encoded));
        };
        if (effect.packet_kind == kPacketDagBlock) {
          const auto peer = peers_state_->getPeer(peer_id);
          if (!peer) {
            throw std::runtime_error("Consensus packet target peer disconnected");
          }
          std::unique_lock lock(peer->mutex_for_sending_dag_blocks_);
          if (!send()) {
            throw std::runtime_error("Consensus DAG packet send failed");
          }
        } else if (!send()) {
          throw std::runtime_error("Consensus packet send failed");
        }
      } else {
        throw std::runtime_error("Unsupported native consensus transport effect");
      }
      return {};
    } catch (const std::exception& error) {
      return {false, error.what()};
    }
  }};
}

std::vector<network::ConsensusEgressPeerSnapshot> RustConsensusTransportPacketHandler::consensusEgressPeerSnapshots(
    const std::vector<network::ConsensusEgressProbe>& probes) const {
  const auto peers = peers_state_->getAllPeers();
  std::vector<network::ConsensusEgressPeerSnapshot> snapshots;
  snapshots.reserve(peers.size());
  for (const auto& [peer_id, peer] : peers) {
    network::ConsensusEgressPeerSnapshot snapshot{};
    snapshot.peer_id = peer_id.asArray();
    snapshot.syncing = peer->syncing_.load();
    snapshot.known_probe_ids.reserve(probes.size());
    for (const auto& probe : probes) {
      bool known = false;
      if (probe.object_kind == kObjectPbftVote) {
        known = peer->isPbftVoteKnown(vote_hash_t(probe.object_hash.data(), vote_hash_t::ConstructFromPointer));
      } else if (probe.object_kind == kObjectPbftBlock) {
        known = peer->isPbftBlockKnown(blk_hash_t(probe.object_hash.data(), blk_hash_t::ConstructFromPointer));
      } else if (probe.object_kind == kObjectTransaction) {
        known = peer->isTransactionKnown(trx_hash_t(probe.object_hash.data(), trx_hash_t::ConstructFromPointer));
      } else if (probe.object_kind == kObjectDagBlock) {
        known = peer->isDagBlockKnown(blk_hash_t(probe.object_hash.data(), blk_hash_t::ConstructFromPointer));
      } else if (probe.object_kind == kObjectPillarVote) {
        known = peer->isPillarVoteKnown(vote_hash_t(probe.object_hash.data(), vote_hash_t::ConstructFromPointer));
      } else {
        throw std::runtime_error("Native consensus egress requested an unsupported peer-known probe");
      }
      if (known) {
        snapshot.known_probe_ids.push_back(probe.probe_id);
      }
    }
    snapshots.push_back(std::move(snapshot));
  }
  return snapshots;
}

network::ConsensusPacketOutcome RustConsensusTransportPacketHandler::routeConsensusEgress(
    network::ConsensusEgressRequest request) {
  const auto outcome = rust_consensus_network_api_->routeConsensusEgress(
      request, [this](const auto& probes) { return consensusEgressPeerSnapshots(probes); },
      consensusTransportExecutor());
  if (request.rebroadcast && outcome.status == 0 && outcome.queued_effect_count != 0) {
    LOG(log_dg_) << "Native vote rebroadcast queued transport effects, family: " << unsigned(request.family);
  }
  return outcome;
}

std::optional<network::ConsensusPacketOutcome> RustConsensusTransportPacketHandler::ingestVotePacket(
    const threadpool::PacketData& packet_data, const std::shared_ptr<TaraxaPeer>& peer, bool validate_max_round_step) {
  if (!packet_data.retained_ingress_) {
    throw std::logic_error("Vote packet arrived without a Rust payload");
  }
  auto& packet = *packet_data.retained_ingress_;
  const auto status = consensus_status_ ? consensus_status_() : network::ConsensusLiveStatus{};
  const network::VotePacketFacts facts{peer->pbft_chain_size_.load(),
                                       status.period,
                                       status.round,
                                       status.step,
                                       kConf.network.ddos_protection.vote_accepting_periods,
                                       kConf.network.ddos_protection.vote_accepting_rounds,
                                       kConf.network.ddos_protection.vote_accepting_steps,
                                       validate_max_round_step,
                                       true,
                                       true};
  const auto source_is_current = [&] {
    return peers_state_->packetSessionPeer(peer->getId(), packet.session_id, packet_data.type_) == peer;
  };
  return rust_consensus_network_api_->ingestVotePacket(packet, static_cast<uint8_t>(packet_data.type_), facts,
                                                               kConf, source_is_current,
                                                               consensusTransportExecutor(peer, packet.session_id));
}

}  // namespace taraxa::network::tarcap
