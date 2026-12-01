#pragma once

#include "network/consensus_network_api.hpp"
#include "network/tarcap/packets_handlers/rust/consensus_transport_packet_handler.hpp"

namespace taraxa::network::tarcap {

/** Rust-mode DAG-sync packet transport adapter over native sequential admission. */
class RustDagSyncPacketHandler final : public RustConsensusTransportPacketHandler {
 public:
  RustDagSyncPacketHandler(const FullNodeConfig& conf, std::shared_ptr<PeersState> peers_state,
                           std::shared_ptr<TimePeriodPacketsStats> packets_stats,
                           net::ConsensusQueryClient consensus_query,
                           network::ConsensusLiveStatusProvider consensus_status,
                           network::ConsensusNetworkApiShared consensus_network_api, const addr_t& node_addr,
                           const std::string& logs_prefix = "");

  static constexpr SubprotocolPacketType kPacketType_ = SubprotocolPacketType::kDagSyncPacket;

 private:
  void process(const threadpool::PacketData& packet_data, const std::shared_ptr<TaraxaPeer>& peer) override;
};

}  // namespace taraxa::network::tarcap
