#include <gtest/gtest.h>
#include <unistd.h>

#include <array>
#include <filesystem>
#include <memory>
#include <string_view>

#include "common/encoding_rlp.hpp"
#include "common/encoding_solidity.hpp"
#include "config/config.hpp"
#include "consensus/consensus_host_ports.hpp"
#include "final_chain/state_api.hpp"
#include "historical_application.hpp"
#include "rustaxa-bridge/application_host_ffi.rs.h"
#include "rustaxa-bridge/ffi.rs.h"
#include "seeded_application.hpp"
#include "transaction/transaction.hpp"

namespace taraxa::final_chain {
namespace {

/** Test-only decoder for the concrete StateAPI identity embedded in provenance and stage markers. */
struct TestConcreteStateIdentity {
  uint64_t policy_version = 0;
  h256 database_identity;
  h256 chain_identity;

  RLP_FIELDS_DEFINE_INPLACE(policy_version, database_identity, chain_identity)
};

/** Test-only decoder for the exact committed provenance returned by the concrete-EVM leaf. */
struct TestConcreteStateProvenance {
  TestConcreteStateIdentity identity;
  uint64_t generation = 0;
  h256 plan_hash;
  state_api::StateDescriptor committed_state;
  h256 transactions_hash;
  h256 rewards_hash;
  h256 projection_hash;
  h256 catalog_hash;

  RLP_FIELDS_DEFINE_INPLACE(identity, generation, plan_hash, committed_state, transactions_hash, rewards_hash,
                            projection_hash, catalog_hash)
};

/** Test-only exact stage marker used to hold StateAPI in its durable pending lifecycle. */
struct TestConcreteExecutionMarker {
  TestConcreteStateIdentity identity;
  uint64_t generation = 0;
  h256 plan_hash;
  EthBlockNumber period = 0;
  state_api::StateDescriptor prior_state;
  h256 transactions_hash;
  h256 rewards_hash;

  RLP_FIELDS_DEFINE_INPLACE(identity, generation, plan_hash, period, prior_state, transactions_hash, rewards_hash)
};

std::array<uint8_t, 32> concreteChainIdentity(const FullNodeConfig& config) {
  constexpr std::string_view kDomain = "rustaxa-final-chain-concrete-chain-identity-v1";
  bytes preimage(kDomain.begin(), kDomain.end());
  const auto genesis_hash = config.genesis.genesisHash();
  preimage.insert(preimage.end(), genesis_hash.begin(), genesis_hash.end());
  return dev::sha3(preimage).asArray();
}

/**
 * Owns the production-shaped application root and exact concrete-EVM leaf used
 * by Rust-enabled host-port tests. Each test receives an isolated native store
 * and FinalChain state database; construction failures fail the fixture.
 */
class ExternalEvmPortTest : public ::testing::Test {
 protected:
  void SetUp() override {
    test_dir =
        std::filesystem::temp_directory_path() / ("rustaxa_external_evm_port_test_" + std::to_string(::getpid()));
    std::filesystem::remove_all(test_dir);
  }

  void TearDown() override { std::filesystem::remove_all(test_dir); }

  void initialize() {
    config.genesis.state.dpos.yield_percentage = 0;
    config.db_path = test_dir / "db";
    fixture = createHistoricalApplication(config);
  }

  std::filesystem::path test_dir;
  FullNodeConfig config;
  HistoricalApplication fixture;
};

TEST_F(ExternalEvmPortTest, MixedOrphanedConcreteStageIsDiscardedOnApplicationRestart) {
  const auto sender = dev::KeyPair::create();
  const auto transfer_receiver = addr_t::random();
  const auto arbitrary_evm_receiver = addr_t::random();
  constexpr uint64_t kGenesisBalance = 1'000'000'000;
  config.genesis.state.initial_balances[sender.address()] = kGenesisBalance;
  ASSERT_NO_THROW(initialize());
  ASSERT_NE(fixture.application, nullptr);

  rustaxa::HostFinalChainPreflightRequest preflight_request{};
  preflight_request.request_id[0] = 1;
  preflight_request.concrete_chain_identity = concreteChainIdentity(config);
  const auto before = fixture.state->loadCommittedState(preflight_request);
  ASSERT_TRUE(before.succeeded) << std::string(before.error_code);
  ASSERT_NE(before.state_api_epoch, 0);
  TestConcreteStateProvenance before_provenance;
  const auto before_provenance_rlp =
      dev::bytes(before.concrete_provenance_rlp.begin(), before.concrete_provenance_rlp.end());
  util::rlp(dev::RLP(before_provenance_rlp), before_provenance);

  const auto marker_rlp = util::rlp_enc(TestConcreteExecutionMarker{
      .identity = before_provenance.identity,
      .generation = before_provenance.generation + 1,
      .plan_hash = h256::random(),
      .period = before.committed_period + 1,
      .prior_state = {before.committed_period, h256(before.committed_state_root.data(), h256::ConstructFromPointer)},
      .transactions_hash = h256::random(),
      .rewards_hash = h256::random(),
  });
  const auto dpos = addr_t("0x00000000000000000000000000000000000000FE");
  const auto input = util::EncodingSolidity::packFunctionCall("getTotalEligibleVotesCount()");
  const auto staged = fixture.state->executeTransactions(
      before.state_api_epoch, marker_rlp,
      {sender.address(), config.genesis.pbft.gas_limit, 1, BlockHeader::difficulty()},
      {{sender.address(), 0, transfer_receiver, 0, 100, 100'000, {}},
       {sender.address(), 0, dpos, 1, 0, 1'000'000, input},
       {sender.address(), 0, arbitrary_evm_receiver, 2, 0, 100'000, {1}}});
  EXPECT_EQ(staged.state_api_epoch, before.state_api_epoch);
  ASSERT_EQ(staged.results.size(), 3);
  for (const auto& result : staged.results) {
    EXPECT_TRUE(result.code_err.empty()) << result.code_err;
    EXPECT_TRUE(result.consensus_err.empty()) << result.consensus_err;
  }
  preflight_request.request_id[0] = 2;
  const auto pending = fixture.state->loadCommittedState(preflight_request);
  ASSERT_TRUE(pending.succeeded) << std::string(pending.error_code);
  EXPECT_EQ(dev::bytes(pending.pending_concrete_marker_rlp.begin(), pending.pending_concrete_marker_rlp.end()),
            marker_rlp);

  // Simulate a process crash after concrete execution but before Rust writes
  // its pending-publication marker. Startup must discard this orphaned stage.
  fixture = {};
  ASSERT_NO_THROW(fixture = createHistoricalApplication(config));
  ASSERT_NE(fixture.application, nullptr);

  preflight_request.request_id[0] = 3;
  const auto reopened = fixture.state->loadCommittedState(preflight_request);
  ASSERT_TRUE(reopened.succeeded) << std::string(reopened.error_code);
  EXPECT_NE(reopened.state_api_epoch, 0);
  EXPECT_NE(reopened.state_api_epoch, before.state_api_epoch);
  EXPECT_TRUE(reopened.pending_concrete_marker_rlp.empty());
  EXPECT_EQ(reopened.committed_period, before.committed_period);
  EXPECT_EQ(reopened.committed_state_root, before.committed_state_root);
  TestConcreteStateProvenance reopened_provenance;
  const auto reopened_provenance_rlp =
      dev::bytes(reopened.concrete_provenance_rlp.begin(), reopened.concrete_provenance_rlp.end());
  util::rlp(dev::RLP(reopened_provenance_rlp), reopened_provenance);
  EXPECT_EQ(reopened_provenance.identity.database_identity, before_provenance.identity.database_identity);
  EXPECT_EQ(reopened_provenance.identity.chain_identity, before_provenance.identity.chain_identity);
  EXPECT_EQ(reopened_provenance.catalog_hash, before_provenance.catalog_hash);

  const auto sender_account = fixture.state->account(sender.address());
  ASSERT_TRUE(sender_account);
  EXPECT_EQ(sender_account->nonce, 0);
  EXPECT_EQ(sender_account->balance, kGenesisBalance);
  EXPECT_FALSE(fixture.state->account(transfer_receiver));
  EXPECT_FALSE(fixture.state->account(arbitrary_evm_receiver));
}

TEST_F(ExternalEvmPortTest, PruneFailsClosedWhileConcreteExecutionIsStaged) {
  initialize();

  rustaxa::HostFinalChainPreflightRequest preflight_request{};
  preflight_request.request_id[0] = 1;
  preflight_request.concrete_chain_identity = concreteChainIdentity(config);
  const auto preflight = fixture.state->loadCommittedState(preflight_request);
  ASSERT_TRUE(preflight.succeeded) << std::string(preflight.error_code);
  ASSERT_NE(preflight.state_api_epoch, 0);

  TestConcreteStateProvenance provenance;
  const auto provenance_rlp =
      dev::bytes(preflight.concrete_provenance_rlp.begin(), preflight.concrete_provenance_rlp.end());
  util::rlp(dev::RLP(provenance_rlp), provenance);
  const auto marker_rlp = util::rlp_enc(TestConcreteExecutionMarker{
      .identity = provenance.identity,
      .generation = provenance.generation + 1,
      .plan_hash = h256::random(),
      .period = preflight.committed_period + 1,
      .prior_state = {preflight.committed_period,
                      h256(preflight.committed_state_root.data(), h256::ConstructFromPointer)},
      .transactions_hash = h256::random(),
      .rewards_hash = h256::random(),
  });

  const auto execution = fixture.state->executeTransactions(
      preflight.state_api_epoch, marker_rlp, {{}, config.genesis.pbft.gas_limit, 1, BlockHeader::difficulty()}, {});
  EXPECT_TRUE(execution.results.empty());
  EXPECT_EQ(execution.state_api_epoch, preflight.state_api_epoch);

  try {
    fixture.state->prune(0);
    FAIL() << "pruning must reject a durable staged concrete execution";
  } catch (const std::exception& error) {
    EXPECT_STREQ(error.what(), "FINAL_CHAIN_CONCRETE_STATE_STAGED");
  }

  preflight_request.request_id[0] = 2;
  const auto staged = fixture.state->loadCommittedState(preflight_request);
  ASSERT_TRUE(staged.succeeded) << std::string(staged.error_code);
  EXPECT_EQ(dev::bytes(staged.pending_concrete_marker_rlp.begin(), staged.pending_concrete_marker_rlp.end()),
            marker_rlp);

  const auto discarded = fixture.state->discardState(rust::Slice<const uint8_t>(marker_rlp.data(), marker_rlp.size()),
                                                     preflight.state_api_epoch);
  ASSERT_TRUE(discarded.succeeded) << std::string(discarded.error_code);
  EXPECT_NE(discarded.state_api_epoch, 0);
  EXPECT_NE(discarded.state_api_epoch, preflight.state_api_epoch);
  EXPECT_NO_THROW(fixture.state->prune(0));
}

TEST_F(ExternalEvmPortTest, ExecutionReportPreservesExactStateApiCodeRetval) {
  const auto sender = dev::KeyPair::create();
  config.genesis.state.initial_balances[sender.address()] = 1'000'000'000;
  initialize();

  rustaxa::HostFinalChainPreflightRequest preflight_request{};
  preflight_request.request_id[0] = 1;
  preflight_request.concrete_chain_identity = concreteChainIdentity(config);
  const auto preflight = fixture.state->loadCommittedState(preflight_request);
  ASSERT_TRUE(preflight.succeeded) << std::string(preflight.error_code);
  ASSERT_NE(preflight.state_api_epoch, 0);

  TestConcreteStateProvenance provenance;
  const auto provenance_rlp =
      dev::bytes(preflight.concrete_provenance_rlp.begin(), preflight.concrete_provenance_rlp.end());
  util::rlp(dev::RLP(provenance_rlp), provenance);
  const auto marker_rlp = util::rlp_enc(TestConcreteExecutionMarker{
      .identity = provenance.identity,
      .generation = provenance.generation + 1,
      .plan_hash = h256::random(),
      .period = preflight.committed_period + 1,
      .prior_state = {preflight.committed_period,
                      h256(preflight.committed_state_root.data(), h256::ConstructFromPointer)},
      .transactions_hash = h256::random(),
      .rewards_hash = h256::random(),
  });

  const auto dpos = addr_t("0x00000000000000000000000000000000000000FE");
  const auto input = util::EncodingSolidity::packFunctionCall("getTotalEligibleVotesCount()");
  const auto execution = fixture.state->executeTransactions(
      preflight.state_api_epoch, marker_rlp,
      {sender.address(), config.genesis.pbft.gas_limit, 1, BlockHeader::difficulty()},
      {{sender.address(), 1, dpos, 0, 0, 1'000'000, input}});
  EXPECT_EQ(execution.state_api_epoch, preflight.state_api_epoch);
  ASSERT_EQ(execution.results.size(), 1);
  ASSERT_TRUE(execution.results[0].code_err.empty()) << execution.results[0].code_err;
  ASSERT_TRUE(execution.results[0].consensus_err.empty()) << execution.results[0].consensus_err;
  const auto expected_output = util::EncodingSolidity::pack(uint64_t{0});
  EXPECT_EQ(execution.results[0].code_retval, expected_output);

  const auto discarded = fixture.state->discardState(rust::Slice<const uint8_t>(marker_rlp.data(), marker_rlp.size()),
                                                     preflight.state_api_epoch);
  ASSERT_TRUE(discarded.succeeded) << std::string(discarded.error_code);
  EXPECT_NE(discarded.state_api_epoch, 0);
  EXPECT_NE(discarded.state_api_epoch, preflight.state_api_epoch);
}

TEST_F(ExternalEvmPortTest, ApplicationAccountQueriesPreservePresentAndMissingRows) {
  const auto present = addr_t::random();
  const auto missing = addr_t::random();
  config.genesis.state.initial_balances = {{present, 123}};
  config.db_path = test_dir / "db";
  const auto application = openSeededApplication(config);

  const auto present_account = application->getAccount(present);
  ASSERT_TRUE(present_account);
  EXPECT_EQ(present_account->nonce, 0);
  EXPECT_EQ(present_account->balance, 123);
  EXPECT_FALSE(application->getAccount(missing));
}

TEST_F(ExternalEvmPortTest, DagGasEstimatePreservesIdentityAndCanonicalResult) {
  const auto sender = dev::KeyPair::create();
  config.genesis.state.initial_balances = {{sender.address(), 1000000000}};
  initialize();

  const auto transaction = std::make_shared<Transaction>(0, 1, 1, 100000, dev::bytes{}, sender.secret(),
                                                         addr_t::random(), config.genesis.chain_id);
  HistoricalGasBatch request{};
  request.effect_id = {.generation = 11, .sequence = 13};
  request.proposal_period = 0;
  request.hashes.push_back(transaction->getHash());
  request.transactions.push_back(transaction->rlp());

  const auto report = fixture.state->estimateDagTransactionGas(request);

  ASSERT_TRUE(report.succeeded) << std::string(report.error_code);
  EXPECT_EQ(report.effect_id.generation, 11);
  EXPECT_EQ(report.effect_id.sequence, 13);
  EXPECT_EQ(report.observed_block, 0);
  EXPECT_EQ(report.proposal_period, request.proposal_period);
  ASSERT_EQ(report.hashes.size(), 1);
  ASSERT_EQ(report.gas_used.size(), 1);
  ASSERT_EQ(report.result_rlps.size(), 1);
  EXPECT_EQ(report.hashes[0], transaction->getHash());
  EXPECT_GT(report.gas_used[0], 0);
  EXPECT_FALSE(report.result_rlps[0].empty());
}

// A rejected stale request cannot poison the owner; a failure after entering
// fallible Go discard must prevent reads/mutations until owner reconstruction.
TEST_F(ExternalEvmPortTest, EpochMismatchAndAmbiguousDiscardHaveDistinctLifetimes) {
  initialize();
  rustaxa::HostFinalChainPreflightRequest preflight_request{};
  preflight_request.request_id[0] = 1;
  preflight_request.concrete_chain_identity = concreteChainIdentity(config);
  const auto before = fixture.state->loadCommittedState(preflight_request);
  ASSERT_TRUE(before.succeeded);
  ASSERT_NE(before.state_api_epoch, 0);

  const std::array<uint8_t, 1> marker{0xc0};  // Not a valid execution marker.
  const auto marker_view = rust::Slice<const uint8_t>(marker.data(), marker.size());
  const auto stale = fixture.state->discardState(marker_view, 0);
  EXPECT_FALSE(stale.succeeded);
  EXPECT_NE(std::string(stale.error_code).find("FINAL_CHAIN_STATE_API_EPOCH_MISMATCH"), std::string::npos);
  const auto still_live = fixture.state->loadCommittedState(preflight_request);
  ASSERT_TRUE(still_live.succeeded);
  EXPECT_EQ(still_live.state_api_epoch, before.state_api_epoch);

  const auto failed = fixture.state->discardState(marker_view, before.state_api_epoch);
  EXPECT_FALSE(failed.succeeded);
  EXPECT_EQ(failed.state_api_epoch, 0);
  const auto poisoned = fixture.state->loadCommittedState(preflight_request);
  EXPECT_FALSE(poisoned.succeeded);
  EXPECT_NE(std::string(poisoned.error_code).find("FINAL_CHAIN_STATE_API_LIFECYCLE_POISONED"), std::string::npos);
  const auto expect_poisoned = [](auto operation) {
    try {
      operation();
      FAIL() << "poisoned StateAPI owner must reject the operation";
    } catch (const std::exception& error) {
      EXPECT_STREQ(error.what(), "FINAL_CHAIN_STATE_API_LIFECYCLE_POISONED");
    }
  };
  expect_poisoned([&] { fixture.state->account(addr_t::random()); });
  expect_poisoned([&] { fixture.state->prune(0); });
}

}  // namespace
}  // namespace taraxa::final_chain
