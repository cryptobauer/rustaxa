#pragma once

#include "cli/config.hpp"
#include "rustaxa-bridge/src/production_ffi.rs.h"

namespace rustaxa {
class NativeSelectedProductionConfig;
}

namespace taraxa {
class App;

// Only fixture targets can project a C++ configuration into native startup input.
std::unique_ptr<rustaxa::NativeSelectedProductionConfig> selectFixtureConfig(const cli::Config& cli);
rust::Box<rustaxa::BridgeConsensusApplication> openFixtureApplication(const cli::Config& cli);
void initializeFixtureApp(App& app, const cli::Config& cli);
}  // namespace taraxa
