#include "network/tarcap/packets_handlers/rust/transaction_packet_handler.hpp"

#include <stdexcept>

#include "network/tarcap/packets_handlers/latest/common/exceptions.hpp"
#include "network/tarcap/taraxa_peer.hpp"

namespace taraxa::network::tarcap {
namespace {

constexpr uint8_t kTransactionEgressFamily = 4;
constexpr uint8_t kEffectMarkPeerKnown = 2;
constexpr uint8_t kObjectTransaction = 2;
constexpr uint8_t kTransactionPacketMalformed = 24;
constexpr uint8_t kTransactionPacketTooLarge = 25;
constexpr uint8_t kTransactionRejected = 26;

}  // namespace

RustTransactionPacketHandler::RustTransactionPacketHandler(const FullNodeConfig& conf,
                                                           std::shared_ptr<PeersState> peers_state,
                                                           std::shared_ptr<TimePeriodPacketsStats> packets_stats,
                                                           network::ConsensusNetworkApiShared consensus_network_api,
                                                           TarcapVersion transport_lane, const addr_t& node_addr,
                                                           const std::string& logs_prefix)
    : ITransactionPacketHandler(conf, std::move(peers_state), std::move(packets_stats), consensus_network_api,
                                node_addr, logs_prefix + "TRANSACTION_PH"),
      consensus_network_api_(std::move(consensus_network_api)),
      transport_lane_(transport_lane) {
  if (!consensus_network_api_) {
    throw std::invalid_argument("Rust transaction packet handler requires consensus network API");
  }
}

void RustTransactionPacketHandler::process(const threadpool::PacketData& packet_data,
                                           const std::shared_ptr<TaraxaPeer>& peer) {
  if (!packet_data.retained_ingress_) {
    throw std::logic_error("Transaction packet arrived without a Rust payload");
  }
  auto& retained = *packet_data.retained_ingress_;
  const auto session_id = retained.session_id;
  const auto& node_id = packet_data.from_node_id_;
  const auto source_is_current = [&] {
    return peers_state_->packetSessionPeer(node_id, session_id, kPacketType_) == peer;
  };
  std::optional<bool> apply_source_effects;
  const auto outcome = consensus_network_api_->ingestTransactionPacket(
      retained, source_is_current, {[&](const network::ConsensusTransportEffect& effect) {
        if (effect.kind != kEffectMarkPeerKnown || effect.object_kind != kObjectTransaction ||
            effect.peer_id != node_id.asArray()) {
          return network::ConsensusTransportExecutionResult{false, "Unexpected transaction ingress effect"};
        }
        if (!apply_source_effects) {
          apply_source_effects = source_is_current();
        }
        if (*apply_source_effects) {
          peer->markTransactionAsKnown(trx_hash_t(effect.object_hash.data(), trx_hash_t::ConstructFromPointer));
        }
        return network::ConsensusTransportExecutionResult{};
      }});
  if (!outcome) {
    return;
  }
  if (outcome->status == kTransactionPacketMalformed || outcome->status == kTransactionPacketTooLarge ||
      outcome->status == kTransactionRejected) {
    throw MaliciousPeerException("Native transaction packet admission rejected peer payload: " + outcome->error_code);
  }
  LOG(log_dg_) << "Native transaction packet admitted " << outcome->admitted_transaction_count << " transactions from "
               << node_id.abridged();
}

void RustTransactionPacketHandler::periodicSendTransactions() {
  if (peers_state_->getPeersCount() == 0) {
    return;
  }
  network::ConsensusEgressRequest request{};
  request.family = kTransactionEgressFamily;
  request.transport_lane = transport_lane_;
  routeConsensusEgress(std::move(request));
}

}  // namespace taraxa::network::tarcap
