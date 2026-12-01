#include "network/tarcap/packets_handlers/latest/common/packet_handler.hpp"

#include "network/tarcap/packets_handlers/latest/common/exceptions.hpp"
#include "network/tarcap/stats/time_period_packets_stats.hpp"

namespace taraxa::network::tarcap {

PacketHandler::PacketHandler(const FullNodeConfig& conf, std::shared_ptr<PeersState> peers_state,
                             std::shared_ptr<TimePeriodPacketsStats> packets_stats, const addr_t& node_addr,
                             const std::string& log_channel_name)
    : kConf(conf), peers_state_(std::move(peers_state)), packets_stats_(std::move(packets_stats)) {
  LOG_OBJECTS_CREATE(log_channel_name);
}
void PacketHandler::processPacket(const threadpool::PacketData& packet_data) {
  try {
    const auto begin = std::chrono::steady_clock::now();

    // It can rarely happen that packet was received and pushed into the queue when peer was still in peers map,
    // in the meantime the connection was lost and we started to process packet from such peer
    std::shared_ptr<TaraxaPeer> source;
#ifdef RUSTAXA_ENABLE
    if (const auto& retained = packet_data.retained_ingress_) {
      source = peers_state_->packetSessionPeer(packet_data.from_node_id_, retained->session_id, packet_data.type_);
      if (!source) {
        return;
      }
    } else
#endif
    {
      auto [peer, reason] = peers_state_->getPacketSenderPeer(packet_data.from_node_id_, packet_data.type_);
      if (!peer) [[unlikely]] {
        LOG(log_wr_) << "Unable to process packet. Reason: " << reason;
        disconnect(packet_data.from_node_id_, dev::p2p::UserReason);
        return;
      }
      source = std::move(peer);
    }

    // Main processing function
    process(packet_data, source);

    auto processing_duration =
        std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::steady_clock::now() - begin);
    auto tp_wait_duration = std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::steady_clock::now() -
                                                                                  packet_data.receive_time_);

#ifdef RUSTAXA_ENABLE
    const auto encoded_size =
        packet_data.retained_ingress_ ? packet_data.retained_ingress_->encoded_size : packet_data.rlp_.data().size();
#else
    const auto encoded_size = packet_data.rlp_.data().size();
#endif
    PacketStats packet_stats{1 /* count */, encoded_size, processing_duration, tp_wait_duration};
    source->addSentPacket(packet_data.type_str_, packet_stats);

    if (kConf.network.ddos_protection.log_packets_stats) {
      packets_stats_->addReceivedPacket(packet_data.type_str_, packet_data.from_node_id_, packet_stats);
    }

  } catch (const MaliciousPeerException& e) {
    // thrown during packets processing -> malicious peer, invalid rlp items count, ...
    // If there is custom peer set in exception, disconnect him, not packet sender
    if (const auto custom_peer = e.getPeer(); custom_peer.has_value()) {
      handle_caught_exception(e.what(), packet_data, *custom_peer, e.getDisconnectReason(),
                              true /* set peer as malicious */);
    } else {
      handle_caught_exception(e.what(), packet_data, packet_data.from_node_id_, e.getDisconnectReason(),
                              true /* set peer as malicious */);
    }
  } catch (const PacketProcessingException& e) {
    // thrown during packets processing...
    handle_caught_exception(e.what(), packet_data, packet_data.from_node_id_, e.getDisconnectReason(),
                            true /* set peer as malicious */);
  } catch (const dev::RLPException& e) {
    // thrown during parsing inside aleth/libdevcore -> type mismatch
    handle_caught_exception(e.what(), packet_data, packet_data.from_node_id_, dev::p2p::DisconnectReason::BadProtocol,
                            true /* set peer as malicious */);
  } catch (const std::exception& e) {
    handle_caught_exception(e.what(), packet_data, packet_data.from_node_id_);
  } catch (...) {
    handle_caught_exception("Unknown exception", packet_data, packet_data.from_node_id_);
  }
}

void PacketHandler::handle_caught_exception(std::string_view exception_msg, const threadpool::PacketData& packet_data,
                                            const dev::p2p::NodeID& peer, dev::p2p::DisconnectReason disconnect_reason,
                                            bool set_peer_as_malicious) {
#ifdef RUSTAXA_ENABLE
  if (const auto& retained = packet_data.retained_ingress_) {
    LOG(log_er_) << exception_msg << " from " << packet_data.from_node_id_.abridged() << " packet " << packet_data.id_;
    peers_state_->disconnectSession(packet_data.from_node_id_, retained->session_id, disconnect_reason,
                                    set_peer_as_malicious);
    return;
  }
#endif
  LOG(log_er_) << "Exception caught during packet processing: " << exception_msg << " ."
               << "PacketData: " << jsonToUnstyledString(packet_data.getPacketDataJson())
               << ", disconnect peer: " << peer.toString();

  if (set_peer_as_malicious) {
    peers_state_->set_peer_malicious(peer);
  }

  disconnect(peer, disconnect_reason);
}

bool PacketHandler::sealAndSend(const dev::p2p::NodeID& node_id, SubprotocolPacketType packet_type,
                                dev::bytes&& rlp_bytes) {
  auto host = peers_state_->host_.lock();
  if (!host) {
    LOG(log_er_) << "sealAndSend failed to obtain host";
    return false;
  }

  if (const auto peer = peers_state_->getPacketSenderPeer(node_id, packet_type); !peer.first) [[unlikely]] {
    LOG(log_wr_) << "Unable to send packet. Reason: " << peer.second;
    host->disconnect(node_id, dev::p2p::UserReason);
    return false;
  }

  const auto begin = std::chrono::steady_clock::now();
  const size_t packet_size = rlp_bytes.size();

  host->send(node_id, TARAXA_CAPABILITY_NAME, packet_type, std::move(rlp_bytes),
             [begin, node_id, packet_size, packet_type, this]() {
               if (!kConf.network.ddos_protection.log_packets_stats) {
                 return;
               }

               PacketStats packet_stats{
                   1 /* count */, packet_size,
                   std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::steady_clock::now() - begin),
                   std::chrono::microseconds{0}};

               packets_stats_->addSentPacket(convertPacketTypeToString(packet_type), node_id, packet_stats);
             });

  return true;
}

void PacketHandler::disconnect(const dev::p2p::NodeID& node_id, dev::p2p::DisconnectReason reason) {
  if (auto host = peers_state_->host_.lock(); host) {
    LOG(log_nf_) << "Disconnect node " << node_id.abridged();
    host->disconnect(node_id, reason);
  } else {
    LOG(log_er_) << "Unable to disconnect node " << node_id.abridged() << " due to invalid host.";
  }
}

}  // namespace taraxa::network::tarcap
