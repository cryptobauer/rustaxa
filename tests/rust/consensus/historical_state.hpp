#pragma once

#include "rust/cxx.h"

namespace rustaxa {
struct HostFinalChainPreflightReport;
struct HostFinalChainPreflightRequest;
}  // namespace rustaxa
namespace taraxa {
/** Borrows the StateAPI owner during recovery. Both operations preserve its process-local epoch. */
class HistoricalState {
 public:
  virtual rustaxa::HostFinalChainPreflightReport committed(
      const rustaxa::HostFinalChainPreflightRequest& request) const = 0;
  virtual rustaxa::HostFinalChainPreflightReport discard(rust::Slice<const uint8_t> marker, uint64_t epoch) const = 0;

 protected:
  ~HistoricalState() = default;
};
}  // namespace taraxa
