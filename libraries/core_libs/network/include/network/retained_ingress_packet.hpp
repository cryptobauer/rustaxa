#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <memory>
#include <optional>

namespace taraxa::network {

class ConsensusNetworkApi;

/** Move-only C++ owner of a Rust ingress packet queued by tarcap. */
class RetainedIngressPacket {
 public:
  ~RetainedIngressPacket();

  RetainedIngressPacket(const RetainedIngressPacket&) = delete;
  RetainedIngressPacket& operator=(const RetainedIngressPacket&) = delete;

  /** Binds the packet to the scheduler ID before the queue takes ownership. */
  void setSourceId(uint64_t source_id);

  struct DagOrder {
    uint64_t level;
    std::array<uint8_t, 65> signature;
  };

  const uint32_t lane;
  const uint64_t session_id;
  const size_t encoded_size;
  const std::optional<DagOrder> dag_order;

 private:
  class Impl;
  friend class ConsensusNetworkApi;
  RetainedIngressPacket(std::unique_ptr<Impl> impl, uint32_t lane, uint64_t session_id, size_t encoded_size,
                        std::optional<DagOrder> dag_order);

  std::unique_ptr<Impl> impl_;
  uint64_t source_id_{0};
};

}  // namespace taraxa::network
