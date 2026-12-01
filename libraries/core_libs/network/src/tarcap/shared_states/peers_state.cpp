#include "network/tarcap/shared_states/peers_state.hpp"

#ifdef RUSTAXA_ENABLE
#include <limits>

#include "libp2p/Session.h"
#else
#include "pbft/pbft_manager.hpp"
#endif

namespace taraxa::network::tarcap {

PeersState::PeersState(std::weak_ptr<dev::p2p::Host> host, const FullNodeConfig& conf)
    : host_(std::move(host)), kConf(conf) {}

std::shared_ptr<TaraxaPeer> PeersState::getPeer(const dev::p2p::NodeID& node_id) const {
  std::shared_lock lock(peers_mutex_);

  auto it_peer = peers_.find(node_id);
  if (it_peer != peers_.end()) {
    return it_peer->second;
  }

  return nullptr;
}

std::shared_ptr<TaraxaPeer> PeersState::getPendingPeer(const dev::p2p::NodeID& node_id) const {
  std::shared_lock lock(peers_mutex_);

  auto it_peer = pending_peers_.find(node_id);
  if (it_peer != pending_peers_.end()) {
    return it_peer->second;
  }

  return nullptr;
}

std::pair<std::shared_ptr<TaraxaPeer>, std::string> PeersState::getPacketSenderPeer(
    const dev::p2p::NodeID& node_id, SubprotocolPacketType packet_type) const {
  std::shared_lock lock(peers_mutex_);

  // If peer is in peers_, it means he already sent us initial status packet and
  // we can receive/send any kind of packet from/to him
  if (const auto it_peer = peers_.find(node_id); it_peer != peers_.end()) {
    return {it_peer->second, ""};
  }

  // If peer is in pending_peers_, it means he has not yet sent us initial status packet and
  // we can receive/send only StatusPacket from/to him
  if (const auto it_peer = pending_peers_.find(node_id); it_peer != pending_peers_.end()) {
    if (packet_type == SubprotocolPacketType::kStatusPacket) {
      return {it_peer->second, ""};
    } else {
      std::ostringstream error;
      error << "Peer " << node_id.abridged()
            << " is only in pending peers - probably did not send initial status packet yet";
      return {nullptr, error.str()};
    }
  }

  std::ostringstream error;
  error << "Peer " << node_id.abridged() << " is not in peers map anymore - probably lost connection";
  return {nullptr, error.str()};
}

std::vector<dev::p2p::NodeID> PeersState::getAllPendingPeersIDs() const {
  std::vector<dev::p2p::NodeID> peers;

  std::shared_lock lock(peers_mutex_);
  peers.reserve(pending_peers_.size());
  std::transform(pending_peers_.begin(), pending_peers_.end(), std::back_inserter(peers),
                 [](std::pair<const dev::p2p::NodeID, std::shared_ptr<TaraxaPeer>> const& peer) { return peer.first; });

  return peers;
}

PeersState::PeersMap PeersState::getAllPeers() const {
  std::shared_lock lock(peers_mutex_);
  return peers_;
}

std::shared_ptr<TaraxaPeer> PeersState::addPendingPeer(const dev::p2p::NodeID& node_id, const std::string& address) {
  std::unique_lock lock(peers_mutex_);
  auto ret =
      pending_peers_.emplace(node_id, std::make_shared<TaraxaPeer>(node_id, kConf.transactions_pool_size, address));
  if (!ret.second) {
    // LOG(log_er_) << "Peer " << node_id.abridged() << " is already in pending peers list";
  }

  return ret.first->second;
}

size_t PeersState::getPeersCount() const {
  std::shared_lock lock(peers_mutex_);

  return peers_.size();
}

void PeersState::erasePeer(dev::p2p::NodeID const& node_id) {
  std::unique_lock lock(peers_mutex_);
  pending_peers_.erase(node_id);
  peers_.erase(node_id);
#ifdef RUSTAXA_ENABLE
  sessions_.erase(node_id);
#endif
}

#ifdef RUSTAXA_ENABLE
bool PeersState::addPendingSession(const std::shared_ptr<dev::p2p::Session>& session, const std::string& address) {
  const auto node_id = session->id();
  std::unique_lock lock(peers_mutex_);
  if (is_peer_malicious(node_id)) {
    return false;
  }
  auto session_id = next_session_id_.load(std::memory_order_relaxed);
  do {
    if (session_id == std::numeric_limits<uint64_t>::max()) {
      return false;
    }
  } while (!next_session_id_.compare_exchange_weak(session_id, session_id + 1, std::memory_order_relaxed));
  sessions_.insert_or_assign(node_id, SessionEntry{session, session_id});
  peers_.erase(node_id);
  pending_peers_.insert_or_assign(node_id,
                                  std::make_shared<TaraxaPeer>(node_id, kConf.transactions_pool_size, address));
  return true;
}

std::optional<uint64_t> PeersState::eraseSession(const std::weak_ptr<dev::p2p::Session>& session,
                                                 const dev::p2p::NodeID& node_id) {
  std::unique_lock lock(peers_mutex_);
  const auto current = sessions_.find(node_id);
  if (current == sessions_.end() || session.owner_before(current->second.connection) ||
      current->second.connection.owner_before(session)) {
    return {};
  }
  const auto session_id = current->second.id;
  sessions_.erase(current);
  pending_peers_.erase(node_id);
  peers_.erase(node_id);
  return session_id;
}

std::optional<uint64_t> PeersState::packetSessionId(const std::shared_ptr<dev::p2p::Session>& session) {
  const auto node_id = session->id();
  std::shared_lock lock(peers_mutex_);
  const auto current = sessions_.find(node_id);
  if (current == sessions_.end() || current->second.connection.lock() != session || !session->acceptsPackets() ||
      is_peer_malicious(node_id)) {
    return {};
  }
  return current->second.id;
}

std::shared_ptr<TaraxaPeer> PeersState::packetSessionPeer(const dev::p2p::NodeID& node_id, uint64_t session_id,
                                                          SubprotocolPacketType packet_type) {
  std::shared_ptr<dev::p2p::Session> connection;
  std::shared_lock lock(peers_mutex_);
  const auto current = sessions_.find(node_id);
  if (current == sessions_.end() || current->second.id != session_id || is_peer_malicious(node_id)) {
    return {};
  }
  connection = current->second.connection.lock();
  if (!connection || !connection->acceptsPackets()) {
    return {};
  }
  if (const auto peer = peers_.find(node_id); peer != peers_.end()) {
    return peer->second;
  }
  if (packet_type == SubprotocolPacketType::kStatusPacket) {
    if (const auto peer = pending_peers_.find(node_id); peer != pending_peers_.end()) {
      return peer->second;
    }
  }
  return {};
}

bool PeersState::markSessionReady(const dev::p2p::NodeID& node_id, uint64_t session_id,
                                  const std::shared_ptr<TaraxaPeer>& peer) {
  std::shared_ptr<dev::p2p::Session> connection;
  std::unique_lock lock(peers_mutex_);
  const auto current = sessions_.find(node_id);
  if (current == sessions_.end() || current->second.id != session_id || is_peer_malicious(node_id)) {
    return false;
  }
  connection = current->second.connection.lock();
  if (!connection || !connection->acceptsPackets()) {
    return false;
  }
  if (const auto ready = peers_.find(node_id); ready != peers_.end()) {
    return ready->second == peer;
  }
  const auto pending = pending_peers_.find(node_id);
  if (pending == pending_peers_.end() || pending->second != peer) {
    return false;
  }
  peers_.emplace(node_id, peer);
  pending_peers_.erase(pending);
  return true;
}

std::shared_ptr<dev::p2p::Session> PeersState::readySessionConnection(const dev::p2p::NodeID& node_id,
                                                                      uint64_t session_id) {
  std::shared_ptr<dev::p2p::Session> connection;
  std::shared_lock lock(peers_mutex_);
  const auto current = sessions_.find(node_id);
  if (current != sessions_.end() && current->second.id == session_id && peers_.contains(node_id) &&
      !is_peer_malicious(node_id)) {
    connection = current->second.connection.lock();
  }
  return connection && connection->acceptsPackets() ? connection : nullptr;
}

bool PeersState::disconnectSession(const dev::p2p::NodeID& node_id, uint64_t session_id,
                                   dev::p2p::DisconnectReason reason, bool malicious) {
  std::shared_ptr<dev::p2p::Session> connection;
  std::unique_lock lock(peers_mutex_);
  const auto current = sessions_.find(node_id);
  if (current == sessions_.end() || current->second.id != session_id) {
    return false;
  }
  connection = current->second.connection.lock();
  if (connection && connection->acceptsPackets()) {
    if (malicious) {
      set_peer_malicious(node_id);
    }
    connection->disconnect(reason);
    return true;
  }
  return false;
}
bool PeersState::markSessionMalicious(const dev::p2p::NodeID& node_id, uint64_t session_id) {
  std::shared_ptr<dev::p2p::Session> connection;
  std::unique_lock lock(peers_mutex_);
  const auto current = sessions_.find(node_id);
  if (current == sessions_.end() || current->second.id != session_id) {
    return false;
  }
  connection = current->second.connection.lock();
  if (!connection || !connection->acceptsPackets()) {
    return false;
  }
  set_peer_malicious(node_id);
  return true;
}
#endif

std::shared_ptr<TaraxaPeer> PeersState::setPeerAsReadyToSendMessages(dev::p2p::NodeID const& node_id,
                                                                     std::shared_ptr<TaraxaPeer> peer) {
  std::unique_lock lock(peers_mutex_);
  pending_peers_.erase(node_id);
  auto ret = peers_.emplace(node_id, std::move(peer));
  if (!ret.second) {
    // LOG(log_er_) << "Peer " << node_id.abridged() << " is already in peers list";
  }

  return ret.first->second;
}

void PeersState::set_peer_malicious(const dev::p2p::NodeID& peer_id) {
  malicious_peers_.emplace(peer_id, std::chrono::steady_clock::now());
}

bool PeersState::is_peer_malicious(const dev::p2p::NodeID& peer_id) {
  if (kConf.network.disable_peer_blacklist) {
    return false;
  }

  // Peers are marked malicious for the time defined in conf_.peer_blacklist_timeout
  if (auto i = malicious_peers_.get(peer_id); i.second) {
    if (kConf.network.peer_blacklist_timeout == 0 ||
        std::chrono::duration_cast<std::chrono::seconds>(std::chrono::steady_clock::now() - i.first).count() <=
            kConf.network.peer_blacklist_timeout) {
      return true;
    } else {
      malicious_peers_.erase(peer_id);
    }
  }

  // Delete any expired item from the list
  if (kConf.network.peer_blacklist_timeout > 0) {
    malicious_peers_.erase([this](const std::chrono::steady_clock::time_point& value) {
      return std::chrono::duration_cast<std::chrono::seconds>(std::chrono::steady_clock::now() - value).count() >
             kConf.network.peer_blacklist_timeout;
    });
  }

  return false;
}

void PeersState::handleMaliciousSyncPeer(const dev::p2p::NodeID& id) {
  set_peer_malicious(id);
  disconnectPeer(id);
}

void PeersState::disconnectPeer(const dev::p2p::NodeID& id) {
  if (auto host = host_.lock(); host) {
    host->disconnect(id, dev::p2p::UserReason);
  }
}

#ifndef RUSTAXA_ENABLE
std::shared_ptr<TaraxaPeer> PeersState::getMaxChainPeer(
    const std::shared_ptr<PbftManager> pbft_mgr, std::function<bool(const std::shared_ptr<TaraxaPeer>&)> filter_func) {
  std::shared_ptr<TaraxaPeer> max_pbft_chain_peer;
  PbftPeriod max_pbft_chain_size = 0;
  uint64_t max_node_dag_level = 0;

  // Find peer with max pbft chain and dag level
  for (auto const& peer : getAllPeers()) {
    // Apply the filter function
    if (!filter_func(peer.second)) {
      continue;
    }

    if (peer.second->pbft_chain_size_ > max_pbft_chain_size) {
      if (peer.second->peer_light_node &&
          pbft_mgr->pbftSyncingPeriod() + peer.second->peer_light_node_history < peer.second->pbft_chain_size_) {
        // TODO: do we neet this log ???
        //        LOG(this->log_er_) << "Disconnecting from light node peer " << peer.first
        //                           << " History: " << peer.second->peer_light_node_history
        //                           << " chain size: " << peer.second->pbft_chain_size_;
        disconnectPeer(peer.first);
        continue;
      }

      max_pbft_chain_size = peer.second->pbft_chain_size_;
      max_node_dag_level = peer.second->dag_level_;
      max_pbft_chain_peer = peer.second;
    } else if (peer.second->pbft_chain_size_ == max_pbft_chain_size && peer.second->dag_level_ > max_node_dag_level) {
      max_node_dag_level = peer.second->dag_level_;
      max_pbft_chain_peer = peer.second;
    }
  }

  return max_pbft_chain_peer;
}
#endif

}  // namespace taraxa::network::tarcap
