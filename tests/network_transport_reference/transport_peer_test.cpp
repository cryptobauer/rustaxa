#include <libdevcore/SHA3.h>
#include <libp2p/Capability.h>
#include <libp2p/Host.h>

#include <charconv>
#include <chrono>
#include <iostream>
#include <limits>
#include <stdexcept>
#include <string_view>
#include <thread>

#include "network/tarcap/packet_types.hpp"

namespace {
using namespace std::chrono_literals;

class EchoCapability final : public dev::p2p::CapabilityFace {
 public:
  EchoCapability(unsigned version, const dev::Public& expected_peer)
      : version_(version), expected_peer_(expected_peer) {}

  std::string name() const override { return "taraxa"; }
  unsigned version() const override { return version_; }
  unsigned messageCount() const override { return taraxa::network::kPacketCount; }

  std::string packetTypeToString(unsigned packet_type) const override {
    return taraxa::network::convertPacketTypeToString(static_cast<taraxa::network::SubprotocolPacketType>(packet_type));
  }

  void onConnect(std::weak_ptr<dev::p2p::Session> session, dev::u256 const& peer_version) override {
    const auto peer = session.lock();
    if (!peer || peer->id() != expected_peer_ || peer_version != version_ || connected_) {
      failed_ = true;
      std::cerr << "Unexpected authenticated peer, taraxa version, or overlapping session\n";
      return;
    }
    connected_ = true;
    std::cout << "CONNECTED " << peer_version << ' ' << peer->id().hex() << std::endl;
  }

  void interpretCapabilityPacket(std::weak_ptr<dev::p2p::Session> session, unsigned packet_type,
                                 dev::RLP const& payload) override {
    if (auto peer = session.lock()) {
      const auto encoded = payload.data();
      const auto size = encoded.size();
      const auto hash = dev::sha3(encoded).hex();
      peer->send(name(), packet_type, encoded.toBytes(), [this, packet_type, size, hash] {
        std::cout << "ECHO " << packet_type << ' ' << size << ' ' << hash << std::endl;
        ++sent_;
      });
    }
  }

  void onDisconnect(dev::p2p::NodeID const& peer) override {
    connected_ = false;
    std::cout << "DISCONNECTED " << peer.hex() << std::endl;
  }

  unsigned sent() const { return sent_; }
  bool connected() const { return connected_; }
  bool failed() const { return failed_; }

 private:
  const unsigned version_;
  const dev::Public expected_peer_;
  unsigned sent_ = 0;
  bool connected_ = false;
  bool failed_ = false;
};

unsigned parse_unsigned(std::string_view value, unsigned maximum) {
  unsigned parsed = 0;
  const auto [end, error] = std::from_chars(value.data(), value.data() + value.size(), parsed);
  if (error != std::errc{} || end != value.data() + value.size() || parsed == 0 || parsed > maximum) {
    throw std::invalid_argument("Invalid number: " + std::string(value));
  }
  return parsed;
}

int run(int argc, char** argv) {
  if (argc != 5 && argc != 6) {
    throw std::invalid_argument(
        "Usage: transport_peer_test <port> <5|6> <expected_echo_count> <peer_public_key_hex> [<peer_port>]");
  }

  const auto port = static_cast<uint16_t>(parse_unsigned(argv[1], 65535));
  const auto version = parse_unsigned(argv[2], 6);
  if (version < 5) {
    throw std::invalid_argument("Expected Taraxa capability version 5 or 6");
  }
  const auto expected = parse_unsigned(argv[3], std::numeric_limits<unsigned>::max());
  if (dev::fromHex(argv[4], dev::WhenError::Throw).size() != dev::Public::size) {
    throw std::invalid_argument("Expected a 64-byte public key");
  }
  const dev::Public remote_key(argv[4]);
  const auto capability = std::make_shared<EchoCapability>(version, remote_key);
  const dev::Secret secret("0000000000000000000000000000000000000000000000000000000000000002");
  dev::p2p::NetworkConfig config("127.0.0.1", port, false, true);
  config.discovery = false;

  const auto host = dev::p2p::Host::make(
      "TaraxaCppLoopback", [capability](auto) { return dev::p2p::Host::CapabilityList{capability}; },
      dev::KeyPair(secret), config);
  if (argc == 6) {
    const auto remote_port = static_cast<uint16_t>(parse_unsigned(argv[5], 65535));
    const auto address = boost::asio::ip::make_address("127.0.0.1");
    host->addNode(dev::p2p::Node(remote_key, {address, remote_port, remote_port}, dev::p2p::PeerType::Required));
  }

  std::cout << "READY " << port << ' ' << host->id().hex() << std::endl;
  const auto deadline = std::chrono::steady_clock::now() + 30s;
  while (!capability->failed() && (capability->sent() < expected || capability->connected()) &&
         std::chrono::steady_clock::now() < deadline) {
    if (host->do_work() == 0) {
      std::this_thread::sleep_for(1ms);
    }
  }

  if (capability->failed() || capability->sent() != expected || capability->connected()) {
    std::cerr << "Expected " << expected << " echoes. Sent " << capability->sent() << ".\n";
    return 1;
  }
  std::cout << "DONE " << capability->sent() << std::endl;
  return 0;
}
}  // namespace

int main(int argc, char** argv) {
  try {
    return run(argc, argv);
  } catch (const std::exception& error) {
    std::cerr << error.what() << '\n';
    return 1;
  }
}
