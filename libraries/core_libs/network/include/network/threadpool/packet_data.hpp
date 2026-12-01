#pragma once

#include <json/value.h>
#include <libp2p/Common.h>

#include <chrono>

#include "network/tarcap/packet_types.hpp"

#ifdef RUSTAXA_ENABLE
#include "network/retained_ingress_packet.hpp"
#endif

namespace taraxa::network::threadpool {

class PacketData {
 public:
  using PacketId = uint64_t;
  enum PacketPriority : size_t { High = 0, Mid, Low, Count };

  PacketData(SubprotocolPacketType type, const dev::p2p::NodeID& from_node_id, std::vector<unsigned char>&& bytes);
  ~PacketData() = default;
#ifndef RUSTAXA_ENABLE
  PacketData(const PacketData&) = default;
  PacketData& operator=(const PacketData&) = default;
#endif
  PacketData(PacketData&&) = default;
  PacketData& operator=(PacketData&&) = default;

  /**
   * @return PacketData json representation
   */
  Json::Value getPacketDataJson() const;

 private:
  /**
   * @param packet_type
   * @return PacketPriority <high/mid/low> based om packet_type
   */
  static inline PacketPriority getPacketPriority(SubprotocolPacketType packet_type);

  // Packet bytes had to be copied here as dev::RLP does not own vector of bytes, it only "points to" it
  std::vector<unsigned char> rlp_bytes_;

 public:
  PacketId id_{0};  // Unique packet id (counter)
  std::chrono::steady_clock::time_point receive_time_;
  SubprotocolPacketType type_;
  // TODO: might not need anymore ???
  std::string type_str_;
  PacketPriority priority_;
  dev::p2p::NodeID from_node_id_;
  dev::RLP rlp_;

#ifdef RUSTAXA_ENABLE
  // Migrated packets keep their bytes in Rust from receipt through dispatch.
  std::unique_ptr<RetainedIngressPacket> retained_ingress_;

  /** Returns whether the scheduler can install a DAG ordering dependency. */
  bool hasDagOrder() const { return !retained_ingress_ || retained_ingress_->dag_order.has_value(); }
#endif
};

}  // namespace taraxa::network::threadpool