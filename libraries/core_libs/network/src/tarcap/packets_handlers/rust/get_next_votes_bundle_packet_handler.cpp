#include "network/tarcap/packets_handlers/rust/get_next_votes_bundle_packet_handler.hpp"

#include <stdexcept>

namespace taraxa::network::tarcap {
namespace {

constexpr uint8_t kMalformedPacket = 11;

}  // namespace

RustGetNextVotesBundlePacketHandler::RustGetNextVotesBundlePacketHandler(
    const FullNodeConfig& conf, std::shared_ptr<PeersState> peers_state,
    std::shared_ptr<TimePeriodPacketsStats> packets_stats, net::ConsensusQueryClient consensus_query,
    network::ConsensusLiveStatusProvider consensus_status, network::ConsensusNetworkApiShared consensus_network_api,
    const addr_t& node_addr, const std::string& logs_prefix)
    : RustConsensusTransportPacketHandler(conf, std::move(peers_state), std::move(packets_stats),
                                          std::move(consensus_query), std::move(consensus_status),
                                          std::move(consensus_network_api), node_addr,
                                          logs_prefix + "GET_NEXT_VOTES_BUNDLE_PH") {}

RustGetNextVotesBundlePacketHandler::~RustGetNextVotesBundlePacketHandler() = default;

void RustGetNextVotesBundlePacketHandler::process(const threadpool::PacketData& packet_data,
                                                  const std::shared_ptr<TaraxaPeer>& peer) {
  if (!packet_data.retained_ingress_) {
    throw std::logic_error("Get-next-votes packet arrived without a Rust payload");
  }
  auto& packet = *packet_data.retained_ingress_;
  const auto node_id = peer->getId();
  const auto session_id = packet.session_id;
  const auto outcome = rust_consensus_network_api_->ingestVoteBundleRequest(
      packet, static_cast<uint8_t>(kPacketType_),
      [&] { return peers_state_->packetSessionPeer(node_id, session_id, kPacketType_) == peer; },
      consensusTransportExecutor(peer, session_id));
  if (!outcome) {
    return;
  }

  if (outcome->status == kMalformedPacket) {
    throw PacketProcessingException("Native get-next-votes admission rejected malformed packet: " + outcome->error_code,
                                    dev::p2p::DisconnectReason::BadProtocol);
  }

  if (outcome->status != 0 && outcome->queued_effect_count == 0) {
    LOG(log_dg_) << "Native next-votes request produced no network work: " << outcome->error_code;
  }
}

}  // namespace taraxa::network::tarcap
