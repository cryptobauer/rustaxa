#pragma once

#include <libp2p/Capability.h>
#include <libp2p/Host.h>

#include <cstdint>
#include <memory>
#include <stdexcept>
#include <utility>
#include <vector>

#include "network/tarcap/packet_types.hpp"

namespace taraxa::core_tests {

// Drive this loopback peer from one test thread. Poll advances the Aleth
// handshake, sends, and receives. The test supplies its receiver's initial
// status so the same peer works with separate reference and candidate fixtures.
class ReferenceTarcapPeer {
 public:
  struct ReceivedPacket {
    unsigned type;
    dev::bytes rlp;
  };

  ReferenceTarcapPeer(const dev::Secret& secret, uint16_t listen_port, unsigned version,
                      const dev::p2p::NodeID& validator, uint16_t validator_port, dev::bytes status_rlp)
      : key_(secret),
        listen_port_(listen_port),
        validator_port_(validator_port),
        validator_(validator),
        capability_(std::make_shared<Tarcap>(version, validator, std::move(status_rlp))) {
    if (listen_port == 0 || validator_port == 0 || (version != 5 && version != 6)) {
      throw std::invalid_argument("Expected nonzero ports and taraxa version 5 or 6");
    }
    reconnect();
  }

  ReferenceTarcapPeer(const ReferenceTarcapPeer&) = delete;
  ReferenceTarcapPeer& operator=(const ReferenceTarcapPeer&) = delete;

  dev::p2p::NodeID id() const { return key_.pub(); }
  bool connected() const { return !capability_->session.expired(); }
  unsigned sessionCount() const { return capability_->sessions; }
  unsigned disconnectCount() const { return capability_->disconnects; }

  void poll() { host_->do_work(); }

  // Returns true when a send is queued on the current Aleth session.
  bool send(network::SubprotocolPacketType type, dev::bytes rlp) {
    if (const auto session = capability_->session.lock(); session && session->isConnected()) {
      session->send(capability_->name(), type, std::move(rlp));
      return true;
    }
    return false;
  }

  std::vector<ReceivedPacket> takePackets() { return std::exchange(capability_->packets, {}); }

  void disconnect() {
    if (const auto session = capability_->session.lock()) {
      session->disconnect(dev::p2p::UserReason);
    }
  }

  // Starts a fresh dial with the same peer key and local port.
  void reconnect() {
    host_.reset();
    dev::p2p::NetworkConfig config("127.0.0.1", listen_port_, false, true);
    config.discovery = false;
    host_ = dev::p2p::Host::make(
        "TaraxaReferencePeer", [capability = capability_](auto) { return dev::p2p::Host::CapabilityList{capability}; },
        key_, config);
    const auto address = boost::asio::ip::make_address("127.0.0.1");
    host_->addNode(
        dev::p2p::Node(validator_, {address, validator_port_, validator_port_}, dev::p2p::PeerType::Required));
  }

 private:
  class Tarcap final : public dev::p2p::CapabilityFace {
   public:
    Tarcap(unsigned version, const dev::p2p::NodeID& validator, dev::bytes status_rlp)
        : version_(version), validator_(validator), status_rlp_(std::move(status_rlp)) {}

    std::string name() const override { return "taraxa"; }
    unsigned version() const override { return version_; }
    unsigned messageCount() const override { return network::kPacketCount; }

    std::string packetTypeToString(unsigned type) const override {
      return network::convertPacketTypeToString(static_cast<network::SubprotocolPacketType>(type));
    }

    void onConnect(std::weak_ptr<dev::p2p::Session> source, const dev::u256& version) override {
      if (const auto peer = source.lock(); peer && peer->id() == validator_ && version == version_) {
        session = source;
        ++sessions;
        peer->send(name(), network::kStatusPacket, dev::bytes(status_rlp_));
      }
    }

    void onDisconnect(const dev::p2p::NodeID& peer) override {
      if (peer == validator_) {
        session.reset();
        ++disconnects;
      }
    }

    void interpretCapabilityPacket(std::weak_ptr<dev::p2p::Session> source, unsigned type,
                                   const dev::RLP& payload) override {
      if (const auto peer = source.lock(); peer && peer == session.lock()) {
        packets.push_back({type, payload.data().toBytes()});
      }
    }

    std::weak_ptr<dev::p2p::Session> session;
    unsigned sessions = 0;
    unsigned disconnects = 0;
    std::vector<ReceivedPacket> packets;

   private:
    const unsigned version_;
    const dev::p2p::NodeID validator_;
    const dev::bytes status_rlp_;
  };

  const dev::KeyPair key_;
  const uint16_t listen_port_;
  const uint16_t validator_port_;
  const dev::p2p::NodeID validator_;
  const std::shared_ptr<Tarcap> capability_;
  std::shared_ptr<dev::p2p::Host> host_;
};

}  // namespace taraxa::core_tests
