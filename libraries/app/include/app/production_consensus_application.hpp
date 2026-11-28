#pragma once
#ifdef RUSTAXA_ENABLE
#include <memory>

#include "config/config.hpp"
#include "rust/cxx.h"
namespace taraxa::cli {
class Config;
}
namespace rustaxa {
struct BridgeConsensusApplication;
class NativeSelectedProductionConfig;

// Validates the CLI selection once. The projection contains only public startup settings.
class NativeSelectedProductionConfigBuilder final {
 public:
  explicit NativeSelectedProductionConfigBuilder(const taraxa::cli::Config& cli);
  std::unique_ptr<NativeSelectedProductionConfig> capture() const;
  rust::Box<BridgeConsensusApplication> open() const;

 private:
  taraxa::FullNodeConfig config_;
};
}  // namespace rustaxa

namespace taraxa {
rust::Box<rustaxa::BridgeConsensusApplication> createQualifiedProductionApplication(const cli::Config& config);
}  // namespace taraxa
#endif
