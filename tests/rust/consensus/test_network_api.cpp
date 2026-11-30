#include <gtest/gtest.h>
#include <unistd.h>

#include <algorithm>
#include <array>
#include <atomic>
#include <cstdint>
#include <filesystem>
#include <future>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

#include "config/config.hpp"
#include "consensus/consensus_host_ports.hpp"
#include "pillar_chain/pillar_block.hpp"
#include "rustaxa-bridge/application_host_ffi.rs.h"
#include "rustaxa-bridge/ffi.rs.h"
#include "seeded_application.hpp"
#include "vote/pillar_vote.hpp"

namespace {

struct TemporaryStorageDirectory {
  TemporaryStorageDirectory() {
    static std::atomic<uint64_t> sequence{0};
    path = std::filesystem::temp_directory_path() /
           ("rustaxa_network_api_bridge_" + std::to_string(::getpid()) + "_" + std::to_string(sequence.fetch_add(1)));
    std::error_code ignored;
    std::filesystem::remove_all(path, ignored);
  }

  ~TemporaryStorageDirectory() {
    std::error_code ignored;
    std::filesystem::remove_all(path, ignored);
  }

  std::filesystem::path path;
};

taraxa::FullNodeConfig networkConfig(const std::filesystem::path& path) {
  taraxa::FullNodeConfig config;
  config.db_path = path;
  config.genesis.state.dpos.yield_percentage = 0;
  config.genesis.state.hardforks.ficus_hf.block_num = 10;
  config.genesis.state.hardforks.ficus_hf.pillar_blocks_interval = 10;
  config.network.sync_level_size = 10;
  config.network.deep_syncing_threshold = 100;
  return config;
}

std::array<uint8_t, 32> hash(uint8_t byte);

std::array<uint8_t, 32> hash(uint8_t byte) {
  std::array<uint8_t, 32> id{};
  id.fill(byte);
  return id;
}

rust::Vec<uint8_t> bridgeBytes(const dev::bytes& bytes) {
  rust::Vec<uint8_t> result;
  result.reserve(bytes.size());
  for (const auto byte : bytes) result.push_back(byte);
  return result;
}

}  // namespace

TEST(ConsensusObserverBridgeTest, canonicalPillarDataPublishesThroughHostPort) {
  TemporaryStorageDirectory directory;
  auto application = taraxa::openSeededApplication(networkConfig(directory.path));
  taraxa::ConsensusProcessPort process(application);
  auto block = std::make_shared<taraxa::pillar_chain::PillarBlock>(
      21, dev::h256(1), taraxa::blk_hash_t(2), dev::h256(3), 4,
      std::vector<taraxa::pillar_chain::PillarBlock::ValidatorVoteCountChange>{});
  auto vote = std::make_shared<taraxa::PillarVote>(taraxa::secret_t::random(), 22, block->getHash());
  const taraxa::pillar_chain::PillarBlockData block_data(block, {vote});
  auto execution_context = std::make_shared<taraxa::util::ThreadPool>(1);
  std::promise<taraxa::PbftPeriod> observed_period;
  auto observed = observed_period.get_future();
  application->pillarBlockObserved().subscribe(
      [&observed_period](const taraxa::pillar_chain::PillarBlockData& value) {
        observed_period.set_value(value.block_->getPeriod());
      },
      execution_context);

  rustaxa::HostConsensusObservationRequest request{};
  request.effect_id = rustaxa::HostEffectId{7, 7};
  request.kind = 3;
  request.hash = block->getHash().asArray();
  request.canonical_rlp = bridgeBytes(block_data.getRlp());
  const auto report = process.consensusObserve(request);

  EXPECT_EQ(report.effect_id.generation, 7);
  EXPECT_EQ(report.effect_id.sequence, 7);
  EXPECT_TRUE(report.succeeded) << std::string(report.error_code);
  ASSERT_EQ(observed.wait_for(std::chrono::seconds(1)), std::future_status::ready);
  EXPECT_EQ(observed.get(), 21);
}

TEST(ConsensusObserverBridgeTest, rejectsMismatchedAndMalformedPillarData) {
  TemporaryStorageDirectory directory;
  auto application = taraxa::openSeededApplication(networkConfig(directory.path));
  taraxa::ConsensusProcessPort process(application);
  auto block = std::make_shared<taraxa::pillar_chain::PillarBlock>(
      21, dev::h256(1), taraxa::blk_hash_t(2), dev::h256(3), 4,
      std::vector<taraxa::pillar_chain::PillarBlock::ValidatorVoteCountChange>{});
  auto vote = std::make_shared<taraxa::PillarVote>(taraxa::secret_t::random(), 22, block->getHash());
  const taraxa::pillar_chain::PillarBlockData block_data(block, {vote});

  rustaxa::HostConsensusObservationRequest mismatch{};
  mismatch.effect_id = rustaxa::HostEffectId{7, 8};
  mismatch.kind = 3;
  mismatch.hash = hash(0xff);
  mismatch.canonical_rlp = bridgeBytes(block_data.getRlp());
  const auto mismatch_report = process.consensusObserve(mismatch);
  EXPECT_FALSE(mismatch_report.succeeded);
  EXPECT_EQ(std::string(mismatch_report.error_code), "OBSERVED_PILLAR_BLOCK_HASH_MISMATCH");

  rustaxa::HostConsensusObservationRequest malformed{};
  malformed.effect_id = rustaxa::HostEffectId{7, 9};
  malformed.kind = 3;
  malformed.hash = block->getHash().asArray();
  malformed.canonical_rlp.push_back(0x80);
  const auto malformed_report = process.consensusObserve(malformed);
  EXPECT_FALSE(malformed_report.succeeded);
  EXPECT_TRUE(std::string(malformed_report.error_code).starts_with("OBSERVATION_FAILED:"));
}
