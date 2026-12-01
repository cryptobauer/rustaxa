#pragma once

#include "network/consensus_network_api.hpp"
#include "network/tarcap/packets_handlers/rust/consensus_transport_packet_handler.hpp"

namespace taraxa::network::tarcap {

/**
 * Rust-mode Get-PBFT-sync transport adapter shared by tarcap versions 5 and 6.
 *
 * The adapter forwards the canonical request RLP, peer identity, source packet
 * identity, and transport version to the application-owned native network API.
 * It holds no PBFT manager, chain, vote manager, or storage dependency. Native
 * ordered effects are executed only through tarcap packet sealing and the live
 * peer context; malformed or unsupported requests are reported and disconnected
 * according to the returned dependency plan.
 */
class RustGetPbftSyncPacketHandler final : public RustConsensusTransportPacketHandler {
 public:
  RustGetPbftSyncPacketHandler(const FullNodeConfig& conf, std::shared_ptr<PeersState> peers_state,
                               std::shared_ptr<TimePeriodPacketsStats> packets_stats,
                               network::ConsensusNetworkApiShared consensus_network_api, const addr_t& node_addr,
                               const std::string& logs_prefix = "");
  ~RustGetPbftSyncPacketHandler() override;

  static constexpr SubprotocolPacketType kPacketType_ = SubprotocolPacketType::kGetPbftSyncPacket;

 private:
  void process(const threadpool::PacketData& packet_data, const std::shared_ptr<TaraxaPeer>& peer) override;
};

}  // namespace taraxa::network::tarcap
