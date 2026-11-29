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
struct HostStartup;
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
class App;

// Select the release TOML entry point before the legacy process parser.
bool hasExplicitTomlConfig(int argc, char* argv[]);
rust::Box<rustaxa::HostStartup> selectExistingTomlNode(int argc, char* argv[]);
void initializeExistingTomlNode(App& app, rustaxa::HostStartup& selected);
void initializeExistingTomlNode(App& app, int argc, char* argv[]);

rust::Box<rustaxa::BridgeConsensusApplication> createQualifiedProductionApplication(const cli::Config& config);
}  // namespace taraxa
#endif
