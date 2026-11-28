#pragma once

#include "app/production_consensus_application.hpp"
#include "consensus/consensus_application.hpp"
#include "rustaxa-bridge/src/production_ffi.rs.h"
#include "test_util/test_util.hpp"

namespace taraxa {
/** Seeds a disposable native pair, closes it, and opens the normal qualified owner. Failures propagate to the test. */
inline SharedConsensusApplication openSeededApplication(
    const FullNodeConfig& config, rustaxa::AppFixtureDiskStep preparation = rustaxa::AppFixtureDiskStep::Prepare) {
  const TestConfig selected(config);
  rustaxa::production_fixture_disk_step(rustaxa::NativeSelectedProductionConfigBuilder(selected).capture(), nullptr,
                                        {preparation, {}, {}, 0, false});
  return std::make_shared<ConsensusApplication>(createQualifiedProductionApplication(selected));
}
}  // namespace taraxa
