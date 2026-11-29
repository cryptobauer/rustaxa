#pragma once

#include "configuration_fixture.hpp"

#include "app/production_consensus_application.hpp"
#include "consensus/consensus_application.hpp"
#include "rustaxa-bridge/src/production_ffi.rs.h"
#include "test_util/test_util.hpp"

namespace taraxa {
/** Creates and closes a disposable native store pair for the selected genesis. */
inline void prepareApplicationFixture(
    const TestConfig& selected, rustaxa::AppFixtureDiskStep preparation = rustaxa::AppFixtureDiskStep::Prepare) {
  rustaxa::production_fixture_disk_step(taraxa::selectFixtureConfig(selected), nullptr,
                                        {preparation, {}, {}, 0, false});
}

/** Opens the qualified owner on a newly prepared fixture pair. */
inline SharedConsensusApplication openSeededApplication(
    const FullNodeConfig& config, rustaxa::AppFixtureDiskStep preparation = rustaxa::AppFixtureDiskStep::Prepare) {
  const TestConfig selected(config);
  prepareApplicationFixture(selected, preparation);
  return std::make_shared<ConsensusApplication>(openFixtureApplication(selected));
}
}  // namespace taraxa
