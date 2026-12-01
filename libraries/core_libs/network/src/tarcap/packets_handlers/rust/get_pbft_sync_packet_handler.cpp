#include "network/tarcap/packets_handlers/rust/get_pbft_sync_packet_handler.hpp"

#include <stdexcept>

namespace taraxa::network::tarcap {

RustGetPbftSyncPacketHandler::RustGetPbftSyncPacketHandler(const FullNodeConfig& conf,
                                                           std::shared_ptr<PeersState> peers_state,
                                                           std::shared_ptr<TimePeriodPacketsStats> packets_stats,
                                                           network::ConsensusNetworkApiShared consensus_network_api,
                                                           const addr_t& node_addr, const std::string& logs_prefix)
    : RustConsensusTransportPacketHandler(conf, std::move(peers_state), std::move(packets_stats), {}, {},
                                          std::move(consensus_network_api), node_addr,
                                          logs_prefix + "GET_PBFT_SYNC_PH") {}

RustGetPbftSyncPacketHandler::~RustGetPbftSyncPacketHandler() = default;

void RustGetPbftSyncPacketHandler::process(const threadpool::PacketData& packet_data,
                                           const std::shared_ptr<TaraxaPeer>& peer) {
  if (!packet_data.retained_ingress_) {
    throw std::logic_error("Get-PBFT-sync packet arrived without a Rust payload");
  }
  auto& packet = *packet_data.retained_ingress_;
  const auto session_id = packet.session_id;
  const auto node_id = peer->getId();
  const auto outcome = rust_consensus_network_api_->servePbftSyncRequest(
      packet, node_id.asArray(),
      [&] { return peers_state_->packetSessionPeer(node_id, session_id, kPacketType_) == peer; },
      network::PbftSyncRequestExecutor{
          .send_packet =
              [&](uint32_t packet_kind, const std::vector<uint8_t>& payload) {
                return sendToSession(node_id, session_id, static_cast<SubprotocolPacketType>(packet_kind),
                                     dev::bytes(payload.begin(), payload.end()));
              },
          .clear_peer_syncing = [&peer] { peer->syncing_ = false; },
          .report_peer =
              [&](uint8_t reason) {
                if (!peers_state_->markSessionMalicious(node_id, session_id)) {
                  throw std::runtime_error("Report session is obsolete");
                }
                LOG(log_wr_) << "Network API reported malicious PBFT sync requester " << node_id
                             << " with reason: " << static_cast<uint32_t>(reason);
              },
          .disconnect_peer =
              [&] {
                if (!peers_state_->disconnectSession(node_id, session_id, dev::p2p::UserReason, false)) {
                  throw std::runtime_error("Disconnect session is obsolete");
                }
              },
      });

  if (outcome && outcome->status != 0 && outcome->queued_effect_count == 0) {
    LOG(log_dg_) << "Native PBFT sync request produced no network work: " << outcome->error_code;
  }
}

}  // namespace taraxa::network::tarcap
