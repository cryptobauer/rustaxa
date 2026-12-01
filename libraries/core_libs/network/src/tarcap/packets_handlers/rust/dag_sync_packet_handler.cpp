#include "network/tarcap/packets_handlers/rust/dag_sync_packet_handler.hpp"

#include <stdexcept>

#include "network/tarcap/packets_handlers/latest/common/exceptions.hpp"
#include "network/tarcap/taraxa_peer.hpp"

namespace taraxa::network::tarcap {
namespace {

constexpr uint8_t kDagPacketMalformed = 29;
constexpr uint8_t kDagBlockRejected = 30;
constexpr uint8_t kDagSyncPeriodAhead = 31;
constexpr uint8_t kDagSyncPeriodBehind = 32;
constexpr uint8_t kDagSyncLocalStale = 37;

}  // namespace

RustDagSyncPacketHandler::RustDagSyncPacketHandler(const FullNodeConfig& conf, std::shared_ptr<PeersState> peers_state,
                                                   std::shared_ptr<TimePeriodPacketsStats> packets_stats,
                                                   net::ConsensusQueryClient consensus_query,
                                                   network::ConsensusLiveStatusProvider consensus_status,
                                                   network::ConsensusNetworkApiShared consensus_network_api,
                                                   const addr_t& node_addr, const std::string& logs_prefix)
    : RustConsensusTransportPacketHandler(conf, std::move(peers_state), std::move(packets_stats),
                                          std::move(consensus_query), std::move(consensus_status),
                                          std::move(consensus_network_api), node_addr, logs_prefix + "DAG_SYNC_PH") {}

void RustDagSyncPacketHandler::process(const threadpool::PacketData& packet_data,
                                       const std::shared_ptr<TaraxaPeer>& peer) {
  if (!packet_data.retained_ingress_) {
    throw std::logic_error("DAG-sync packet arrived without a Rust payload");
  }
  auto& packet = *packet_data.retained_ingress_;
  const auto source_is_current = [&] {
    return peers_state_->packetSessionPeer(peer->getId(), packet.session_id, kPacketType_) == peer;
  };
  const auto outcome = rust_consensus_network_api_->ingestDagSyncPacket(
      packet, source_is_current,
      network::DagPacketExecutor{
          [this, &peer](const auto& peer_id, const auto& hash) {
            if (peer_id == peer->getId().asArray() && peers_state_->getPeer(peer->getId()) == peer) {
              peer->markTransactionAsKnown(trx_hash_t(hash.data(), trx_hash_t::ConstructFromPointer));
            }
          },
          [this, &peer](const auto& peer_id, const auto& hash) {
            if (peer_id == peer->getId().asArray() && peers_state_->getPeer(peer->getId()) == peer) {
              peer->markDagBlockAsKnown(blk_hash_t(hash.data(), blk_hash_t::ConstructFromPointer));
            }
          },
          {},
          {}});
  if (!outcome || !source_is_current()) {
    return;
  }
  if (outcome->status == kDagSyncLocalStale) {
    peer->completeDagSyncRequest(outcome->request_period);
    return;
  }
  if (outcome->status == kDagSyncPeriodAhead) {
    if (peer->pbft_chain_size_ < outcome->response_period) {
      peer->pbft_chain_size_ = outcome->response_period;
    }
    peer->completeDagSyncRequest(outcome->request_period);
    startSyncingPbft();
    return;
  }
  if (outcome->status == kDagPacketMalformed || outcome->status == kDagBlockRejected ||
      outcome->status == kDagSyncPeriodBehind) {
    throw MaliciousPeerException("Native DAG-sync admission rejected peer payload: " + outcome->error_code);
  }
  for (const auto& block : outcome->blocks) {
    if (block.block_level > peer->dag_level_) {
      peer->dag_level_ = block.block_level;
    }
  }
  peer->peer_dag_synced_ = true;
  peer->peer_dag_synced_time_ =
      std::chrono::duration_cast<std::chrono::seconds>(std::chrono::system_clock::now().time_since_epoch()).count();
  peer->completeDagSyncRequest(outcome->request_period);
}

}  // namespace taraxa::network::tarcap
