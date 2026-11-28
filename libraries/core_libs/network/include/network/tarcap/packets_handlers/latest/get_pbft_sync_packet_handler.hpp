#pragma once

#include "common/packet_handler.hpp"
#ifdef RUSTAXA_ENABLE
#include "network/consensus_query.hpp"
#else
#include "pbft/pbft_chain.hpp"
#endif
#include "network/tarcap/packets/latest/get_pbft_sync_packet.hpp"

namespace taraxa {
#ifndef RUSTAXA_ENABLE
class DbStorage;
#endif
class PbftChain;
class PbftManager;
class VoteManager;
}  // namespace taraxa

namespace taraxa::network::tarcap {

class PbftSyncingState;

class GetPbftSyncPacketHandler : public PacketHandler {
 public:
  GetPbftSyncPacketHandler(const FullNodeConfig& conf, std::shared_ptr<PeersState> peers_state,
                           std::shared_ptr<TimePeriodPacketsStats> packets_stats,
                           std::shared_ptr<PbftSyncingState> pbft_syncing_state, std::shared_ptr<PbftManager> pbft_mgr,
                           net::ConsensusQueryClient pbft_chain, std::shared_ptr<VoteManager> vote_mgr,
#ifndef RUSTAXA_ENABLE
                           std::shared_ptr<DbStorage> db,  // RUSTAXA_NETWORK_COMPAT_LEGACY_ONLY: legacy sync egress.
#endif
                           const addr_t& node_addr, const std::string& logs_prefix = "");
  ~GetPbftSyncPacketHandler() override;

  // Packet type that is processed by this handler
  static constexpr SubprotocolPacketType kPacketType_ = SubprotocolPacketType::kGetPbftSyncPacket;

 private:
  virtual void process(const threadpool::PacketData& packet_data, const std::shared_ptr<TaraxaPeer>& peer) override;

 protected:
  virtual void sendPbftBlocks(const std::shared_ptr<TaraxaPeer>& peer, PbftPeriod from_period,
                              size_t blocks_to_transfer, bool pbft_chain_synced);

  std::shared_ptr<PbftSyncingState> pbft_syncing_state_;
  std::shared_ptr<PbftManager> pbft_mgr_;
  net::ConsensusQueryClient pbft_chain_;
  std::shared_ptr<VoteManager> vote_mgr_;
#ifndef RUSTAXA_ENABLE
  std::shared_ptr<DbStorage> db_;  // RUSTAXA_NETWORK_COMPAT_LEGACY_ONLY: legacy sync egress storage.
#endif
};

}  // namespace taraxa::network::tarcap
