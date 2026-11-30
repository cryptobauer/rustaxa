#include "network/network.hpp"

#include <gtest/gtest.h>

#include <atomic>
#include <chrono>
#include <future>
#include <iostream>
#include <set>
#include <thread>
#include <unordered_set>
#include <vector>

#include "app/app.hpp"
#include "common/init.hpp"
#include "common/encoding_rlp.hpp"
#include "common/jsoncpp.hpp"
#include "common/lazy.hpp"
#include "config/config.hpp"
#include "dag/dag.hpp"
#ifndef RUSTAXA_ENABLE
#include "dag/dag_block_proposer.hpp"
#endif
#include "final_chain/final_chain.hpp"
#include "logger/logger.hpp"
#ifdef RUSTAXA_ENABLE
#include <libp2p/Session.h>

#include "consensus/consensus_host_ports.hpp"
#include "network/consensus_query.hpp"
#include "network/tarcap/packets/latest/get_pillar_votes_bundle_packet.hpp"
#include "network/tarcap/packets/latest/pillar_vote_packet.hpp"
#include "network/tarcap/packets/latest/pillar_votes_bundle_packet.hpp"
#include "network/tarcap/packets/latest/status_packet.hpp"
#include "network/tarcap/packets/latest/transaction_packet.hpp"
#include "network/tarcap/packets/latest/vote_packet.hpp"
#include "network/tarcap/packets/latest/votes_bundle_packet.hpp"
#include "network_transport_reference/reference_tarcap_peer.hpp"
#include "rust/consensus/seeded_application.hpp"
#endif
#ifndef RUSTAXA_ENABLE
#include "network/tarcap/packets/latest/pbft_sync_packet.hpp"
#include "network/tarcap/packets_handlers/interface/pillar_vote_packet_handler.hpp"
#include "network/tarcap/packets_handlers/latest/dag_block_packet_handler.hpp"
#include "network/tarcap/packets_handlers/latest/get_dag_sync_packet_handler.hpp"
#include "network/tarcap/packets_handlers/latest/get_next_votes_bundle_packet_handler.hpp"
#include "network/tarcap/packets_handlers/latest/status_packet_handler.hpp"
#include "network/tarcap/packets_handlers/latest/transaction_packet_handler.hpp"
#include "network/tarcap/packets_handlers/latest/vote_packet_handler.hpp"
#include "network/tarcap/packets_handlers/latest/votes_bundle_packet_handler.hpp"
#include "pbft/pbft_manager.hpp"
#endif
#include "pbft/period_data.hpp"
#include "test_util/samples.hpp"
#include "test_util/test_util.hpp"
#include "vote/pillar_vote.hpp"

namespace taraxa::core_tests {

using dev::p2p::Host;
using vrf_wrapper::VrfSortitionBase;

const unsigned NUM_TRX = 10;
auto g_secret = Lazy([] {
  return dev::Secret("3800b2875669d9b2053c1aff9224ecfdc411423aac5b5a73d7a45ced1c3b9dcd",
                     dev::Secret::ConstructFromStringType::FromHex);
});
auto g_signed_trx_samples = Lazy([] { return samples::createSignedTrxSamples(0, NUM_TRX, g_secret); });

struct NetworkTest : public NodesTest {
  std::vector<FullNodeConfig> make_app_node_cfgs(size_t count, size_t validators, uint speed) {
    auto configs = make_node_cfgs(count, validators, speed);
#ifdef RUSTAXA_ENABLE
    for (const auto& config : configs) prepareApplicationFixture(TestConfig(config));
#endif
    return configs;
  }
#ifdef RUSTAXA_ENABLE
  static std::shared_ptr<const rustaxa::BridgeProductionNetwork> startRustNetwork(const FullNodeConfig& config,
                                                                      const ConsensusApplication& application,
                                                                      bool discovery = false) {
    rustaxa::ProductionNetworkStartup settings{};
    settings.listen_ip = rust::String(config.network.listen_ip);
    settings.listen_port = config.network.listen_port;
    settings.network_file = rust::String(config.net_file_path().string());
    settings.secret = config.getFirstWallet().node_secret.makeInsecure().asArray();
    settings.max_peers = config.network.max_peer_count;
    settings.transaction_interval_ms = config.network.transaction_interval_ms;
    settings.peer_blacklist_timeout_sec = config.network.peer_blacklist_timeout;
    settings.disable_peer_blacklist = config.network.disable_peer_blacklist;
    settings.transaction_cache_size = config.transactions_pool_size;
    settings.chain_id = config.genesis.chain_id;
    for (const auto& wallet : config.wallets) {
      settings.wallets.push_back({wallet.node_secret.makeInsecure().asArray()});
    }
    settings.vote_accepting_periods = config.network.ddos_protection.vote_accepting_periods;
    settings.vote_accepting_rounds = config.network.ddos_protection.vote_accepting_rounds;
    settings.vote_accepting_steps = config.network.ddos_protection.vote_accepting_steps;
    settings.sync_level_size = config.network.sync_level_size;
    settings.queue_limit = config.network.ddos_protection.max_packets_queue_size;
    settings.discovery_enabled = discovery;
    settings.advertised_ip = rust::String(config.network.public_ip);
    settings.ideal_peer_count = config.network.ideal_peer_count;
    for (const auto& seed : config.network.boot_nodes) {
      const auto id = dev::Public(seed.id);
      settings.boot_peers.push_back(
          {id.asArray(), rust::String(seed.ip), seed.port, config.network.trusted_nodes.contains(id)});
    }
    for (const auto& id : config.network.trusted_nodes) settings.trusted_nodes.push_back({id.asArray()});
    auto owner = std::make_shared<rust::Box<rustaxa::BridgeProductionNetwork>>(
        rustaxa::start_production_network(application.service(), std::move(settings)));
    return {owner, &**owner};
  }

#endif
};

#ifdef RUSTAXA_ENABLE
TEST(ConsensusHostPortsTest, processClocksExposeMonotonicAndUnixDomains) {
  ConsensusProcessPort process;
  const auto unix_before = static_cast<uint64_t>(
      std::chrono::duration_cast<std::chrono::seconds>(std::chrono::system_clock::now().time_since_epoch()).count());
  const auto monotonic_before = process.consensusNowMillis();
  const auto unix_observed = process.consensusUnixTimeSeconds();
  const auto monotonic_after = process.consensusNowMillis();
  const auto unix_after = static_cast<uint64_t>(
      std::chrono::duration_cast<std::chrono::seconds>(std::chrono::system_clock::now().time_since_epoch()).count());

  EXPECT_LE(unix_before, unix_observed);
  EXPECT_LE(unix_observed, unix_after);
  EXPECT_LE(monotonic_before, monotonic_after);
}
#endif

#ifndef RUSTAXA_ENABLE
TEST_F(NetworkTest, pillar_vote_rebroadcast_resends_vote_known_to_peer) {
  class TestPillarVotePacketHandler final : public network::tarcap::IPillarVotePacketHandler {
   public:
    explicit TestPillarVotePacketHandler(std::shared_ptr<network::tarcap::PeersState> peers_state)
        : IPillarVotePacketHandler({}, std::move(peers_state), {}, {}, {}, "") {}

    void sendPillarVote(const std::shared_ptr<network::tarcap::TaraxaPeer>& peer,
                        const std::shared_ptr<PillarVote>&) override {
      sent_to.push_back(peer->getId());
    }
    void process(const network::threadpool::PacketData&, const std::shared_ptr<network::tarcap::TaraxaPeer>&) override {
    }

    std::vector<dev::p2p::NodeID> sent_to;
  };

  const auto peer_key = dev::KeyPair::create();
  const dev::p2p::NodeID peer_id(peer_key.pub());
  auto peers_state = std::make_shared<network::tarcap::PeersState>(std::weak_ptr<dev::p2p::Host>(), FullNodeConfig{});
  auto peer = peers_state->addPendingPeer(peer_id, {});
  peers_state->setPeerAsReadyToSendMessages(peer_id, peer);

  const auto vote = std::make_shared<PillarVote>(secret_t::random(), PbftPeriod{1}, blk_hash_t{123});
  ASSERT_TRUE(peer->markPillarVoteAsKnown(vote->getHash()));
  TestPillarVotePacketHandler handler(std::move(peers_state));

  handler.onNewPillarVote(vote, false);
  EXPECT_TRUE(handler.sent_to.empty());

  handler.onNewPillarVote(vote, true);
  ASSERT_EQ(handler.sent_to.size(), 1);
  EXPECT_EQ(handler.sent_to.front(), peer_id);
}
#endif

// Test verifies saving network to a file and restoring it from a file
// is successful. Once restored from the file it is able to reestablish
// connections even with boot nodes down
TEST_F(NetworkTest, save_network) {
  auto node_cfgs = make_app_node_cfgs(3, 0, 20);
  for (const auto& config : node_cfgs) {
    std::filesystem::remove(config.net_file_path());
#ifdef RUSTAXA_ENABLE
    std::filesystem::remove(config.net_file_path().string() + ".rust");
#endif
  }

  {
    auto nodes = launch_nodes(node_cfgs);
    const auto& node1 = nodes[0];
    const auto& node2 = nodes[1];
    const auto& node3 = nodes[2];

    EXPECT_HAPPENS({120s, 100ms}, [&](auto& ctx) {
      WAIT_EXPECT_EQ(ctx, node1->getNetwork()->getPeerCount(), 2)
      WAIT_EXPECT_EQ(ctx, node2->getNetwork()->getPeerCount(), 2)
      WAIT_EXPECT_EQ(ctx, node3->getNetwork()->getPeerCount(), 2)
    });
  }

#ifdef RUSTAXA_ENABLE
  auto nodes = launch_nodes({node_cfgs[1], node_cfgs[2]});
#else
  auto nodes = launch_nodes({node_cfgs[0], node_cfgs[1]});
#endif
  const auto& node1 = nodes[0];
  const auto& node2 = nodes[1];

  EXPECT_HAPPENS({120s, 100ms}, [&](auto& ctx) {
    WAIT_EXPECT_EQ(ctx, node1->getNetwork()->getPeerCount(), 1)
    WAIT_EXPECT_EQ(ctx, node2->getNetwork()->getPeerCount(), 1)
  });
}

#ifndef RUSTAXA_ENABLE
// Test creates two Network setup and verifies sending blocks between is successful
TEST_F(NetworkTest, transfer_lot_of_blocks) {
  auto node_cfgs = make_node_cfgs(2, 1, 20);
  auto nodes = launch_nodes(node_cfgs);
  const auto& node1 = nodes[0];
  const auto& node2 = nodes[1];

  // Stop PBFT manager
  stopConsensus(node1);
  stopConsensus(node2);

  const auto db1 = node1->getDB();
  const auto dag_mgr1 = node1->getDagManager();
  const auto dag_mgr2 = node2->getDagManager();
  const auto nw1 = node1->getNetwork();
  const auto nw2 = node2->getNetwork();

  auto trxs = samples::createSignedTrxSamples(0, 1500, g_secret);
  const auto estimation = node1->getTransactionManager()
                              ->estimateTransactionGas(trxs[0], node1->getFinalChain()->lastBlockNumber())
                              .gas_used;

  // node1 add one valid block
  const auto proposal_level = 1;
  const auto proposal_period = *db1->getProposalPeriodForDagLevel(proposal_level);
  const auto period_block_hash = db1->getPeriodBlockHash(proposal_period);
#ifdef RUSTAXA_ENABLE
  // PBFT is stopped above, so native current parameters remain equal to genesis.
  const SortitionParams sortition_params = node1->getConfig().genesis.sortition;
#else
  const auto sortition_params = dag_mgr1->sortitionParamsManager().getSortitionParams(proposal_period);
#endif
  vdf_sortition::VdfSortition vdf(sortition_params, node1->getVrfSecretKey(),
                                  VrfSortitionBase::makeVrfInput(proposal_level, period_block_hash), 1, 1);
  const auto dag_genesis = node1->getConfig().genesis.dag_genesis_block.getHash();
  dev::bytes vdf_msg = DagManager::getVdfMessage(dag_genesis, {trxs[0]});
  vdf.computeVdfSolution(sortition_params, vdf_msg, false);
  auto blk = std::make_shared<DagBlock>(dag_genesis, proposal_level, vec_blk_t{}, vec_trx_t{trxs[0]->getHash()},
                                        estimation, vdf, node1->getSecretKey());
  const auto block_hash = blk->getHash();
  dag_mgr1->addDagBlock(std::move(blk), {trxs[0]});
  std::vector<std::shared_ptr<DagBlock>> dag_blocks;

  {
    const auto proposal_period = *db1->getProposalPeriodForDagLevel(proposal_level + 1);
    const auto period_block_hash = db1->getPeriodBlockHash(proposal_period);
#ifdef RUSTAXA_ENABLE
    const SortitionParams sortition_params = node1->getConfig().genesis.sortition;
#else
    const auto sortition_params = dag_mgr1->sortitionParamsManager().getSortitionParams(proposal_period);
#endif

    for (int i = 0; i < 100; ++i) {
      vdf_sortition::VdfSortition vdf(sortition_params, node1->getVrfSecretKey(),
                                      VrfSortitionBase::makeVrfInput(proposal_level + 1, period_block_hash), 1, 1);
      dev::bytes vdf_msg = DagManager::getVdfMessage(block_hash, {trxs[i]});
      vdf.computeVdfSolution(sortition_params, vdf_msg, false);
      DagBlock blk(block_hash, proposal_level + 1, {}, {trxs[i]->getHash()}, estimation, vdf, node1->getSecretKey());
      dag_blocks.emplace_back(std::make_shared<DagBlock>(blk));
    }
  }

  for (auto trx : trxs) {
    auto tx = trx;
    node1->getTransactionManager()->insertValidatedTransaction(std::move(tx));
  }
  for (size_t i = 0; i < dag_blocks.size(); i++) {
    if (dag_mgr1->verifyBlock(dag_blocks[i]).first == DagManager::VerifyBlockReturnType::Verified)
      dag_mgr1->addDagBlock(dag_blocks[i], {trxs[i]});
  }
  wait({1s, 200ms}, [&](auto& ctx) { WAIT_EXPECT_NE(ctx, dag_mgr1->getDagBlock(block_hash), nullptr) });
  const auto node1_period = node1->getPbftProgress().finalized_period;
  const auto node2_period = node2->getPbftProgress().finalized_period;
  std::cout << "node1 period " << node1_period << ", node2 period " << node2_period << std::endl;
  nw2->getSpecificHandler<network::tarcap::IDagBlockPacketHandler>(network::SubprotocolPacketType::kDagBlockPacket)
      ->requestDagBlocks(nw2->getPeer(nw1->getNodeId()));

  std::cout << "Waiting Sync ..." << std::endl;
  wait({120s, 200ms}, [&](auto& ctx) { WAIT_EXPECT_NE(ctx, dag_mgr2->getDagBlock(block_hash), nullptr) });
}

// TODO: debug why the test take so long...
TEST_F(NetworkTest, propagate_block) {
  auto node_cfgs = make_node_cfgs(5, 1);
  auto nodes = launch_nodes(node_cfgs);
  const auto& node1 = nodes[0];

  // Stop PBFT manager
  for (auto& node : nodes) {
    stopConsensus(node);
  }

  const auto db1 = node1->getDB();
  const auto dag_mgr1 = node1->getDagManager();

  auto trxs = samples::createSignedTrxSamples(0, 1, g_secret);
  const auto estimation = node1->getTransactionManager()
                              ->estimateTransactionGas(trxs[0], node1->getFinalChain()->lastBlockNumber())
                              .gas_used;

  // node1 add one valid block
  const auto proposal_level = 1;
  const auto proposal_period = *db1->getProposalPeriodForDagLevel(proposal_level);
  const auto period_block_hash = db1->getPeriodBlockHash(proposal_period);
#ifdef RUSTAXA_ENABLE
  // PBFT is stopped above, so native current parameters remain equal to genesis.
  const SortitionParams sortition_params = node1->getConfig().genesis.sortition;
#else
  const auto sortition_params = dag_mgr1->sortitionParamsManager().getSortitionParams(proposal_period);
#endif
  vdf_sortition::VdfSortition vdf(sortition_params, node1->getVrfSecretKey(),
                                  VrfSortitionBase::makeVrfInput(proposal_level, period_block_hash), 1, 1);
  const auto dag_genesis = node1->getConfig().genesis.dag_genesis_block.getHash();
  dev::bytes vdf_msg = DagManager::getVdfMessage(dag_genesis, {trxs[0]});
  vdf.computeVdfSolution(sortition_params, vdf_msg, false);
  auto blk = std::make_shared<DagBlock>(dag_genesis, proposal_level, vec_blk_t{}, vec_trx_t{trxs[0]->getHash()},
                                        estimation, vdf, node1->getSecretKey());

  const auto block_hash = blk->getHash();

  // Add block gossip it to connected peers
  dag_mgr1->addDagBlock(std::move(blk), {trxs[0]});

  wait({1s, 200ms}, [&](auto& ctx) { WAIT_EXPECT_NE(ctx, dag_mgr1->getDagBlock(block_hash), nullptr) });

  std::cout << "Waiting Sync ..." << std::endl;
  wait({20s, 200ms}, [&](auto& ctx) {
    for (const auto& node : nodes) {
      const auto dag_mgr = node->getDagManager();
      WAIT_EXPECT_NE(ctx, dag_mgr->getDagBlock(block_hash), nullptr)
    }
  });
}

#ifndef RUSTAXA_ENABLE
TEST_F(NetworkTest, DISABLED_update_peer_chainsize) {
  auto node_cfgs = make_node_cfgs(2, 1, 5);
  auto nodes = launch_nodes(node_cfgs);

  stopConsensus(nodes[0]);
  nodes[1]->getPbftManager()->stop();

  wait_connect(nodes);

  auto nw1 = nodes[0]->getNetwork();
  auto nw2 = nodes[1]->getNetwork();

  const auto& node1 = nodes[0];
  const auto& node1_pbft_chain = node1->getPbftChain();
  const PbftPeriod expected_chain_size = 10;

  // Artificially increase node1 chain_size, which is then sent through VotePacket
  for (auto i = node1_pbft_chain->getPbftChainSize(); i < expected_chain_size; i++) {
    node1_pbft_chain->updatePbftChain(kNullBlockHash, kNullBlockHash);
  }
  EXPECT_EQ(node1_pbft_chain->getPbftChainSize(), expected_chain_size);

  std::vector<vote_hash_t> reward_votes{};
  auto pbft_block = std::make_shared<PbftBlock>(blk_hash_t(1), kNullBlockHash, kNullBlockHash, kNullBlockHash,
                                                node1->getPbftManager()->getPbftPeriod(), node1->getAddress(),
                                                node1->getSecretKey(), reward_votes);
  auto vote = node1->getVoteManager()->generateVote(
      pbft_block->getBlockHash(), PbftVoteTypes::propose_vote, pbft_block->getPeriod(),
      node1->getPbftManager()->getPbftRound() + 1, value_proposal_state, node1->getConfig().getFirstWallet());

  auto node1_id = nw1->getNodeId();
  auto node2_id = nw2->getNodeId();

  EXPECT_NE(nw2->getPeer(node1_id)->pbft_chain_size_, expected_chain_size);
  nw1->getSpecificHandler<network::tarcap::IVotePacketHandler>(network::SubprotocolPacketType::kVotePacket)
      ->sendPbftVote(nw1->getPeer(node2_id), vote, pbft_block);
  EXPECT_HAPPENS({5s, 100ms},
                 [&](auto& ctx) { WAIT_EXPECT_EQ(ctx, nw2->getPeer(node1_id)->pbft_chain_size_, expected_chain_size) });
}
#endif

TEST_F(NetworkTest, malicious_peers) {
  FullNodeConfig conf;
  conf.network.peer_blacklist_timeout = 2;
  std::shared_ptr<dev::p2p::Host> host;
  EXPECT_EQ(conf.network.disable_peer_blacklist, false);
  network::tarcap::PeersState state1(host, conf);
  dev::p2p::NodeID id1(1);
  dev::p2p::NodeID id2(2);
  state1.set_peer_malicious(id1);
  EXPECT_EQ(state1.is_peer_malicious(id1), true);
  EXPECT_EQ(state1.is_peer_malicious(id2), false);

  conf.network.peer_blacklist_timeout = 0;
  network::tarcap::PeersState state2(host, conf);
  state2.set_peer_malicious(id1);
  EXPECT_EQ(state2.is_peer_malicious(id1), true);
  EXPECT_EQ(state2.is_peer_malicious(id2), false);

  conf.network.peer_blacklist_timeout = 2;
  conf.network.disable_peer_blacklist = true;
  network::tarcap::PeersState state3(host, conf);
  state1.set_peer_malicious(id1);
  EXPECT_EQ(state3.is_peer_malicious(id1), false);
  EXPECT_EQ(state3.is_peer_malicious(id2), false);

  conf.network.peer_blacklist_timeout = 0;
  conf.network.disable_peer_blacklist = true;
  network::tarcap::PeersState state4(host, conf);
  state1.set_peer_malicious(id1);
  EXPECT_EQ(state4.is_peer_malicious(id1), false);
  EXPECT_EQ(state4.is_peer_malicious(id2), false);

  thisThreadSleepForMilliSeconds(3100);

  EXPECT_EQ(state1.is_peer_malicious(id1), false);
  EXPECT_EQ(state1.is_peer_malicious(id2), false);

  EXPECT_EQ(state2.is_peer_malicious(id1), true);
  EXPECT_EQ(state2.is_peer_malicious(id2), false);

  EXPECT_EQ(state3.is_peer_malicious(id1), false);
  EXPECT_EQ(state3.is_peer_malicious(id2), false);

  EXPECT_EQ(state4.is_peer_malicious(id1), false);
  EXPECT_EQ(state4.is_peer_malicious(id2), false);
}

TEST_F(NetworkTest, sync_large_pbft_block) {
  const uint32_t MAX_PACKET_SIZE = 15 * 1024 * 1024;  // 15 MB -> 15 * 1024 * 1024 B
  auto node_cfgs = make_node_cfgs(2, 1, 5);
  node_cfgs[0].genesis.pbft.gas_limit = TEST_BLOCK_GAS_LIMIT;
  node_cfgs[1].genesis.pbft.gas_limit = TEST_BLOCK_GAS_LIMIT;
  auto nodes = launch_nodes({node_cfgs[0]});

  // Create 250 transactions, each one has 10k dummy data
  bytes dummy_100k_data(100000, 0);
  auto signed_trxs = samples::createSignedTrxSamples(0, 500, nodes[0]->getSecretKey(), dummy_100k_data);

  // node1 own all coins, could produce blocks by itself
  stopConsensus(nodes[0]);

  auto nw1 = nodes[0]->getNetwork();

  for (size_t i = 0; i < signed_trxs.size(); i++) {
    // Splits transactions into multiple dag blocks. Size of dag blocks should be about 5MB for 50 10k transactions
    if ((i + 1) % 50 == 0) {
      wait({20s, 10ms}, [&](auto& ctx) {
        auto trx_pool_size = nodes[0]->getTransactionManager()->getTransactionPoolSize();
        ctx.fail_if(trx_pool_size > 0);
      });
    }
    nodes[0]->getTransactionManager()->insertTransaction(signed_trxs[i]);
  }

  startConsensus(nodes[0]);
  EXPECT_HAPPENS({30s, 100ms},
                 [&](auto& ctx) { WAIT_EXPECT_GT(ctx, nodes[0]->getPbftProgress().non_empty_finalized_periods, 0) });
  stopConsensus(nodes[0]);

  // Verify that a block over MAX_PACKET_SIZE is created
  auto total_size = 0;
  auto non_empty_last_period = nodes[0]->getPbftProgress().finalized_period;
  while (non_empty_last_period > 0) {
    auto pbft_block = nodes[0]->getDB()->getPbftBlock(non_empty_last_period);
    if (!pbft_block.has_value()) {
      non_empty_last_period--;
      continue;
    }
    total_size = pbft_block->rlp(true).size();
    auto blocks = nodes[0]->getDB()->getFinalizedDagBlockHashesByPeriod(non_empty_last_period);
    for (auto b : blocks) {
      auto block = nodes[0]->getDB()->getDagBlock(b);
      EXPECT_NE(block, nullptr);
      total_size += block->rlp(true).size();
      for (auto t : block->getTrxs()) {
        auto trx = nodes[0]->getDB()->getTransaction(t);
        EXPECT_NE(trx, nullptr);
        total_size += trx->rlp().size();
      }
    }
    break;
  }
  EXPECT_GT(total_size, MAX_PACKET_SIZE);

  // Launch node2, node2 own 0 balance, could not vote
  auto nodes2 = launch_nodes({node_cfgs[1]});
  // verify that the large pbft block is synced
  EXPECT_HAPPENS({100s, 100ms}, [&](auto& ctx) {
    WAIT_EXPECT_EQ(ctx, nodes2[0]->getPbftProgress().finalized_period, nodes[0]->getPbftProgress().finalized_period)
  });

  auto pbft_blocks1 = nodes[0]->getDB()->getPbftBlock(non_empty_last_period);
  auto pbft_blocks2 = nodes2[0]->getDB()->getPbftBlock(non_empty_last_period);
  if (pbft_blocks1->rlp(true) != pbft_blocks2->rlp(true)) {
    std::cout << "PBFT block1 " << *pbft_blocks1 << std::endl;
    std::cout << "PBFT block2 " << *pbft_blocks2 << std::endl;
  }
  EXPECT_EQ(pbft_blocks1->rlp(true), pbft_blocks2->rlp(true));
}

// Test creates two Network setup and verifies sending transaction
// between is successful
TEST_F(NetworkTest, transfer_transaction) {
  auto node_cfgs = make_node_cfgs(2, 0, 20);
  auto nodes = launch_nodes(node_cfgs);
  const auto& node1 = nodes[0];
  const auto& node2 = nodes[1];

  // Stop PBFT manager
  stopConsensus(node1);
  stopConsensus(node2);

  const auto nw1 = node1->getNetwork();
  const auto nw2 = node2->getNetwork();

  auto nw1_nodeid = nw1->getNodeId();
  auto nw2_nodeid = nw2->getNodeId();

  const auto peer2 = nw1->getPeer(nw2_nodeid);
  const auto peer1 = nw2->getPeer(nw1_nodeid);
  EXPECT_NE(peer2, nullptr);
  EXPECT_NE(peer1, nullptr);

  std::pair<SharedTransactions, std::vector<trx_hash_t>> transactions;
  transactions.first.push_back(g_signed_trx_samples[0]);

  nw2->getSpecificHandler<network::tarcap::ITransactionPacketHandler>(
         network::SubprotocolPacketType::kTransactionPacket)
      ->sendTransactions(peer1, std::move(transactions));
  const auto tx_mgr1 = node1->getTransactionManager();
  EXPECT_HAPPENS({2s, 200ms},
                 [&](auto& ctx) { WAIT_EXPECT_TRUE(ctx, tx_mgr1->getTransaction(g_signed_trx_samples[0]->getHash())) });
}

// Test creates one node with testnet network ID and one node with main ID and verifies that connection fails
TEST_F(NetworkTest, node_chain_id) {
  auto node_cfgs = make_node_cfgs(2);
  {
    auto node_cfgs_ = node_cfgs;
    node_cfgs_[0].genesis.chain_id = 1;
    node_cfgs_[1].genesis.chain_id = 1;
    auto nodes = launch_nodes(node_cfgs_);
  }
  // we need to cleanup datadirs because we saved previous genesis_hash in db. And it is different after chain_id
  // change
  CleanupDirs();
  {
    node_cfgs[0].genesis.chain_id = 1;
    node_cfgs[1].genesis.chain_id = 2;

    auto nodes = create_nodes(node_cfgs, true /*start*/);

    taraxa::thisThreadSleepForMilliSeconds(1000);
    EXPECT_EQ(nodes[0]->getNetwork()->getPeerCount(), 0);
    EXPECT_EQ(nodes[1]->getNetwork()->getPeerCount(), 0);
  }
}

// Test creates a DAG on one node and verifies that the second node syncs with it and that the resulting DAG on the
// other end is the same
TEST_F(NetworkTest, node_sync) {
  auto node_cfgs = make_node_cfgs(2, 1, 5);
  auto node1 = create_nodes({node_cfgs[0]}, true /*start*/).front();
  // Stop PBFT manager
  stopConsensus(node1);

  // Allow node to start up
  taraxa::thisThreadSleepForMilliSeconds(1000);

  std::vector<std::pair<std::shared_ptr<DagBlock>, std::shared_ptr<Transaction>>> blks;
  // Generate DAG blocks
  const auto dag_genesis = node1->getConfig().genesis.dag_genesis_block.getHash();
  const auto sk = node1->getSecretKey();
  const auto vrf_sk = node1->getVrfSecretKey();
  const auto estimation =
      node1->getTransactionManager()
          ->estimateTransactionGas(g_signed_trx_samples[0], node1->getFinalChain()->lastBlockNumber())
          .gas_used;
  SortitionConfig vdf_config(node_cfgs[0].genesis.sortition);

  auto propose_level = 1;
  const auto period_block_hash = node1->getDB()->getPeriodBlockHash(propose_level);
  vdf_sortition::VdfSortition vdf1(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);

  dev::bytes vdf_msg1 = DagManager::getVdfMessage(dag_genesis, {g_signed_trx_samples[1]});
  vdf1.computeVdfSolution(vdf_config, vdf_msg1, false);
  auto blk1 = std::make_shared<DagBlock>(dag_genesis, propose_level, vec_blk_t{},
                                         vec_trx_t{g_signed_trx_samples[1]->getHash()}, estimation, vdf1, sk);

  propose_level = 2;
  vdf_sortition::VdfSortition vdf2(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  dev::bytes vdf_msg2 = DagManager::getVdfMessage(blk1->getHash(), {g_signed_trx_samples[2]});
  vdf2.computeVdfSolution(vdf_config, vdf_msg2, false);
  auto blk2 = std::make_shared<DagBlock>(blk1->getHash(), propose_level, vec_blk_t{},
                                         vec_trx_t{g_signed_trx_samples[2]->getHash()}, estimation, vdf2, sk);

  propose_level = 3;
  vdf_sortition::VdfSortition vdf3(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  dev::bytes vdf_msg3 = DagManager::getVdfMessage(blk2->getHash(), {g_signed_trx_samples[3]});
  vdf3.computeVdfSolution(vdf_config, vdf_msg3, false);
  auto blk3 = std::make_shared<DagBlock>(blk2->getHash(), propose_level, vec_blk_t{},
                                         vec_trx_t{g_signed_trx_samples[3]->getHash()}, estimation, vdf3, sk);

  propose_level = 4;
  vdf_sortition::VdfSortition vdf4(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  dev::bytes vdf_msg4 = DagManager::getVdfMessage(blk3->getHash(), {g_signed_trx_samples[4]});
  vdf4.computeVdfSolution(vdf_config, vdf_msg4, false);
  auto blk4 = std::make_shared<DagBlock>(blk3->getHash(), propose_level, vec_blk_t{},
                                         vec_trx_t{g_signed_trx_samples[4]->getHash()}, estimation, vdf4, sk);

  propose_level = 5;
  vdf_sortition::VdfSortition vdf5(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  dev::bytes vdf_msg5 = DagManager::getVdfMessage(blk4->getHash(), {g_signed_trx_samples[5]});
  vdf5.computeVdfSolution(vdf_config, vdf_msg5, false);
  auto blk5 = std::make_shared<DagBlock>(blk4->getHash(), propose_level, vec_blk_t{},
                                         vec_trx_t{g_signed_trx_samples[5]->getHash()}, estimation, vdf5, sk);

  propose_level = 6;
  vdf_sortition::VdfSortition vdf6(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  dev::bytes vdf_msg6 = DagManager::getVdfMessage(blk5->getHash(), {g_signed_trx_samples[6]});
  vdf6.computeVdfSolution(vdf_config, vdf_msg6, false);
  auto blk6 = std::make_shared<DagBlock>(blk5->getHash(), propose_level, vec_blk_t{blk4->getHash(), blk3->getHash()},
                                         vec_trx_t{g_signed_trx_samples[6]->getHash()}, estimation, vdf6, sk);

  blks.push_back(std::make_pair(blk1, g_signed_trx_samples[1]));
  blks.push_back(std::make_pair(blk2, g_signed_trx_samples[2]));
  blks.push_back(std::make_pair(blk3, g_signed_trx_samples[3]));
  blks.push_back(std::make_pair(blk4, g_signed_trx_samples[4]));
  blks.push_back(std::make_pair(blk5, g_signed_trx_samples[5]));
  blks.push_back(std::make_pair(blk6, g_signed_trx_samples[6]));

  for (size_t i = 0; i < blks.size(); ++i) {
    node1->getTransactionManager()->insertValidatedTransaction(std::move(blks[i].second));
    EXPECT_EQ(node1->getDagManager()->verifyBlock(blks[i].first).first, DagManager::VerifyBlockReturnType::Verified);
    node1->getDagManager()->addDagBlock(std::move(blks[i].first));
  }

  EXPECT_HAPPENS({30s, 500ms}, [&](auto& ctx) {
    WAIT_EXPECT_LT(ctx, 6, node1->getDagManager()->getNumVerticesInDag().first)
    WAIT_EXPECT_LT(ctx, 7, node1->getDagManager()->getNumEdgesInDag().first)
  });

  auto node2 = create_nodes({node_cfgs[1]}, true /*start*/).front();

  std::cout << "Waiting Sync..." << std::endl;
  EXPECT_HAPPENS({45s, 1500ms}, [&](auto& ctx) {
    WAIT_EXPECT_LT(ctx, 6, node2->getDagManager()->getNumVerticesInDag().first)
    WAIT_EXPECT_LT(ctx, 7, node2->getDagManager()->getNumEdgesInDag().first)
  });
}

#endif

// Test creates a PBFT chain on one node and verifies
// that the second node syncs with it and that the resulting
// chain on the other end is the same
#ifdef RUSTAXA_ENABLE
TEST_F(NetworkTest, rust_mode_consensus_lifecycle_and_pbft_sync_via_query_client) {
  auto node_cfgs = make_app_node_cfgs(2, 1, 20);
  auto node1 = create_nodes({node_cfgs[0]}, true /*start*/).front();

  EXPECT_HAPPENS({30s, 100ms},
                 [&](auto& ctx) { WAIT_EXPECT_GE(ctx, node1->getPbftProgress().finalized_period, PbftPeriod{2}) });
  const auto application = node1->getConsensusApplication();
  ASSERT_TRUE(application);
  node1->stopConsensus();
  const auto stopped_period = application->runtimeStatus().period;
  std::this_thread::sleep_for(200ms);
  EXPECT_EQ(application->runtimeStatus().period, stopped_period);

  node1->startConsensus();
  EXPECT_HAPPENS({10s, 100ms},
                 [&](auto& ctx) { WAIT_EXPECT_GT(ctx, application->runtimeStatus().period, stopped_period) });
  node1->stopConsensus();
  const auto expected_period = node1->getPbftProgress().finalized_period;
  const auto node1_query = node1->getConsensusApplication()->queryClient();
  ASSERT_TRUE(node1_query);
  const auto expected_block = (*node1_query)->consensus_query_pbft_block_hash_by_period(expected_period);
  ASSERT_TRUE(expected_block.found);

  auto node2 = create_nodes({node_cfgs[1]}, true /*start*/).front();
  EXPECT_TRUE(wait_connect({node1, node2}));
  EXPECT_HAPPENS({45s, 100ms},
                 [&](auto& ctx) { WAIT_EXPECT_EQ(ctx, node2->getPbftProgress().finalized_period, expected_period) });
  const auto node2_query = node2->getConsensusApplication()->queryClient();
  ASSERT_TRUE(node2_query);
  const auto synced_block = (*node2_query)->consensus_query_pbft_block_hash_by_period(expected_period);
  ASSERT_TRUE(synced_block.found);
  EXPECT_EQ(synced_block.hash, expected_block.hash);
}

TEST_F(NetworkTest, rust_mode_transaction_proposal_and_peer_sync_use_native_application_root) {
  auto nodes = launch_nodes(make_app_node_cfgs(2, 1, 20));
  ASSERT_TRUE(wait_connect(nodes));

  struct DagObservations {
    std::mutex mutex;
    std::unordered_set<trx_hash_t> transactions;
  };
  const auto observed = std::make_shared<DagObservations>();
  const auto executor = std::make_shared<util::ThreadPool>(1);
  nodes[1]->getConsensusApplication()->dagBlockObserved().subscribe(
      [observed](const std::shared_ptr<DagBlock>& block) {
        std::lock_guard lock(observed->mutex);
        observed->transactions.insert(block->getTrxs().begin(), block->getTrxs().end());
      },
      executor);
  TransactionClient client(nodes[0]);
  const auto submitted = client.coinTransfer(addr(), 1, true);
  ASSERT_EQ(submitted.stage, TransactionClient::TransactionStage::executed);
  const auto transaction_hash = submitted.trx->getHash();
  const auto peer_query = nodes[1]->getConsensusApplication()->queryClient();

  EXPECT_HAPPENS({60s, 100ms}, [&](auto& ctx) {
    const auto transaction = (*peer_query)->consensus_query_transaction_by_hash(transaction_hash.asArray());
    std::lock_guard lock(observed->mutex);
    WAIT_EXPECT_TRUE(ctx, (transaction.found && transaction.location_found &&
                           observed->transactions.contains(transaction_hash)));
  });
  executor->stop();
}

TEST_F(NetworkTest, rust_mode_cpp_reference_peers_observe_transaction_gossip) {
  for (const auto version : {5, 6}) {
    constexpr auto path = "rust_socket";
    SCOPED_TRACE(testing::Message() << version << " " << path);
    std::cout << "TRANSACTION_WIRE_CASE path=" << path << " version=" << version << std::endl;
    CleanupDirs();
    auto configs = make_node_cfgs(3, 0, 20);
    auto& config = configs[1];
    config.network.boot_nodes.clear();
    config.network.peer_blacklist_timeout = 1;
    const TestConfig selected(config);
    prepareApplicationFixture(selected);
    const auto receiver = std::static_pointer_cast<App>(create_node(config, true));
    const auto receiver_network = receiver->getNetwork();
    const auto receiver_id = receiver_network->getNodeId();
    const auto port = receiver_network->listenPort();
    const auto query = receiver->getConsensusApplication()->queryClient();
    ASSERT_TRUE(query);
    struct Observations {
      std::mutex mutex;
      std::vector<trx_hash_t> hashes;
    };
    const auto observed = std::make_shared<Observations>();
    const auto executor = std::make_shared<util::ThreadPool>(1);
    receiver->getConsensusApplication()->transactionObserved().subscribe(
        [observed](const trx_hash_t& hash) {
          std::lock_guard lock(observed->mutex);
          observed->hashes.push_back(hash);
        },
        executor);

    const auto status = util::rlp_enc(network::tarcap::StatusPacket{
        PbftPeriod{0}, PbftRound{1}, 0, false,
        network::tarcap::StatusPacket::InitialData{config.genesis.chain_id, config.genesis.genesisHash(), 1, 0, 0,
                                                   false, PbftPeriod{0}}});
    ReferenceTarcapPeer source(configs[0].getFirstWallet().node_secret, configs[0].network.listen_port, version,
                               receiver_id, port, status);
    ReferenceTarcapPeer observer(configs[2].getFirstWallet().node_secret, configs[2].network.listen_port, version,
                                 receiver_id, port, status);
    const auto poll = [&] {
      source.poll();
      observer.poll();
    };
    const auto ready = [&] {
      poll();
      return source.connected() && observer.connected() && receiver_network->getPeerCount() == 2;
    };
    ASSERT_HAPPENS({15s, 20ms}, [&](auto& ctx) { WAIT_EXPECT_TRUE(ctx, ready()); });

    const auto sign = [&](uint64_t nonce) {
      return std::make_shared<Transaction>(nonce, 1, 1000000000, TEST_TX_GAS_LIMIT, dev::bytes{},
                                           configs[0].getFirstWallet().node_secret,
                                           addr_t("3333333333333333333333333333333333333333"), config.genesis.chain_id);
    };
    const auto first = sign(1);
    const auto next = sign(2);
    const std::vector<trx_hash_t> extra_hashes{
        trx_hash_t("1111111111111111111111111111111111111111111111111111111111111111"),
        trx_hash_t("2222222222222222222222222222222222222222222222222222222222222222")};
    const auto check = [&](const auto& transaction, size_t expected_queue_size) {
      const auto input = util::rlp_enc(network::tarcap::TransactionPacket{{transaction}, extra_hashes});
      const auto expected = util::rlp_enc(network::tarcap::TransactionPacket{{transaction}, {}});
      std::cout << "TRANSACTION_WIRE_INPUT path=" << path << " version=" << version << " rlp=" << dev::toHex(input)
                << '\n';
      ASSERT_TRUE(source.send(network::kTransactionPacket, input));
      bool received = false;
      bool source_echo = false;
      ASSERT_HAPPENS({15s, 20ms}, [&](auto& ctx) {
        poll();
        for (const auto& packet : observer.takePackets()) {
          if (packet.type == network::kTransactionPacket && packet.rlp == expected) {
            received = true;
          }
        }
        for (const auto& packet : source.takePackets()) {
          if (packet.type == network::kTransactionPacket && dev::RLP(packet.rlp)[0].itemCount() == 1 &&
              dev::RLP(packet.rlp)[0][0].data().toBytes() == transaction->rlp()) {
            source_echo = true;
          }
        }
        const auto queue_size = (*query)->consensus_query_live_transaction_status().queue_size;
        std::lock_guard lock(observed->mutex);
        WAIT_EXPECT_TRUE(ctx, (received && queue_size == expected_queue_size &&
                               observed->hashes.size() == expected_queue_size &&
                               observed->hashes.back() == transaction->getHash()));
      });
      EXPECT_FALSE(source_echo);
      std::cout << "TRANSACTION_WIRE_OUTPUT path=" << path << " version=" << version << " rlp=" << dev::toHex(expected)
                << '\n';
    };
    ASSERT_EQ((*query)->consensus_query_live_transaction_status().queue_size, 0);
    ASSERT_NO_FATAL_FAILURE(check(first, 1));
    const auto disconnects = source.disconnectCount();
    std::cout << "TRANSACTION_WIRE_INPUT path=" << path << " version=" << version << " rlp=c0\n";
    ASSERT_TRUE(source.send(network::kTransactionPacket, {0xc0}));
    ASSERT_HAPPENS({10s, 20ms}, [&](auto& ctx) {
      poll();
      WAIT_EXPECT_GT(ctx, source.disconnectCount(), disconnects);
    });
    ASSERT_EQ((*query)->consensus_query_live_transaction_status().queue_size, 1);
    std::this_thread::sleep_for(2100ms);
    source.reconnect();
    ASSERT_HAPPENS({15s, 20ms}, [&](auto& ctx) { WAIT_EXPECT_TRUE(ctx, ready()); });
    ASSERT_NO_FATAL_FAILURE(check(next, 2));
    ASSERT_TRUE(source.send(network::kGetDagSyncPacket, {0xc2, 0x80, 0xc0}));
    const dev::bytes expected_sync{0xc4, 0x80, 0x80, 0xc0, 0xc0};
    bool received_sync = false;
    ASSERT_HAPPENS({10s, 20ms}, [&](auto& ctx) {
      poll();
      for (const auto& packet : source.takePackets()) {
        received_sync |= packet.type == network::kDagSyncPacket && packet.rlp == expected_sync;
      }
      WAIT_EXPECT_TRUE(ctx, received_sync);
    });
    std::cout << "RUST_DAG_SYNC_WIRE version=" << version << " rlp=" << dev::toHex(expected_sync) << std::endl;
    receiver->stopConsensus();
    receiver_network->stop();
    executor->stop();
    EXPECT_THROW(receiver->startConsensus(), std::logic_error);
  }
}

TEST_F(NetworkTest, rust_socket_peers_gossip_a_native_transaction) {
  auto configs = make_node_cfgs(2, 0, 20);
  const auto producer = openSeededApplication(configs[0]);
  const auto consumer = openSeededApplication(configs[1]);
  configs[1].network.boot_nodes.clear();
  const auto receiving_host = startRustNetwork(configs[1], *consumer, true);
  configs[0].network.boot_nodes = {{configs[1].getFirstWallet().node_pk.toString(), "127.0.0.1",
                                   receiving_host->listen_port()}};
  const auto sending_host = startRustNetwork(configs[0], *producer, true);
  ASSERT_HAPPENS({10s, 20ms}, [&](auto& ctx) {
    WAIT_EXPECT_EQ(ctx, sending_host->ready_peers(), 1);
    WAIT_EXPECT_EQ(ctx, receiving_host->ready_peers(), 1);
  });
  ConsensusProcess producer_process(producer, configs[0]);
  ConsensusProcess consumer_process(consumer, configs[1]);
  producer_process.startWithRustNetwork(sending_host);
  consumer_process.startWithRustNetwork(receiving_host);
  const auto transaction = std::make_shared<Transaction>(
      1, 1, 1000000000, TEST_TX_GAS_LIMIT, dev::bytes{}, configs[0].getFirstWallet().node_secret,
      addr_t("3333333333333333333333333333333333333333"), configs[0].genesis.chain_id);
  ASSERT_TRUE(producer->submitTransaction(transaction, configs[0]).accepted);
  const auto query = consumer->queryClient();
  ASSERT_HAPPENS({10s, 20ms}, [&](auto& ctx) {
    WAIT_EXPECT_EQ(ctx, (*query)->consensus_query_live_transaction_status().queue_size, 1);
  });
}

TEST_F(NetworkTest, rust_socket_disconnects_malformed_packet_sources) {
  for (const auto kind : {network::kStatusPacket, network::kGetNextVotesSyncPacket,
                          network::kGetPillarVotesBundlePacket, network::kGetPbftSyncPacket,
                          network::kGetDagSyncPacket, network::kDagSyncPacket, network::kVotePacket,
                          network::kVotesBundlePacket, network::kPillarVotePacket,
                          network::kPillarVotesBundlePacket, network::kDagBlockPacket}) {
    SCOPED_TRACE(static_cast<unsigned>(kind));
    CleanupDirs();
    const auto configs = make_node_cfgs(2, 0, 20);
    const auto& config = configs[1];
    const auto application = openSeededApplication(config);
    const auto host = startRustNetwork(config, *application);
    const auto status = util::rlp_enc(network::tarcap::StatusPacket{
        PbftPeriod{0}, PbftRound{1}, 0, false,
        network::tarcap::StatusPacket::InitialData{config.genesis.chain_id, config.genesis.genesisHash(), 1, 0, 0,
                                                   false, PbftPeriod{0}}});
    ReferenceTarcapPeer source(configs[0].getFirstWallet().node_secret, configs[0].network.listen_port, 6,
                               config.getFirstWallet().node_pk, host->listen_port(), status);
    ASSERT_HAPPENS({10s, 20ms}, [&](auto& ctx) {
      source.poll();
      WAIT_EXPECT_EQ(ctx, host->ready_peers(), 1);
    });
    ASSERT_TRUE(source.send(kind, {0xc0}));
    ASSERT_HAPPENS({10s, 20ms}, [&](auto& ctx) {
      source.poll();
      WAIT_EXPECT_GT(ctx, source.disconnectCount(), 0);
    });
  }
}

TEST_F(NetworkTest, rust_socket_syncs_finalized_pbft_from_rust_peer) {
  auto configs = make_node_cfgs(2, 1, 20);
  configs[0].network.boot_nodes.clear();
  const auto producer = openSeededApplication(configs[0]);
  const auto producer_host = startRustNetwork(configs[0], *producer, true);
  ConsensusProcess producer_process(producer, configs[0]);
  producer_process.startWithRustNetwork(producer_host);
  const auto producer_query = producer->queryClient();
  ASSERT_HAPPENS({30s, 50ms}, [&](auto& ctx) {
    WAIT_EXPECT_GE(ctx, net::consensusPbftProgress(producer_query).finalized_period, 2);
  });
  producer_process.stop();
  const auto period = net::consensusPbftProgress(producer_query).finalized_period;
  const auto expected = (*producer_query)->consensus_query_pbft_block_hash_by_period(period);
  ASSERT_TRUE(expected.found);

  const auto receiver = openSeededApplication(configs[1]);
  configs[1].network.boot_nodes = {{configs[0].getFirstWallet().node_pk.toString(), "127.0.0.1",
                                   producer_host->listen_port()}};
  const auto receiver_host = startRustNetwork(configs[1], *receiver, true);
  ConsensusProcess receiver_process(receiver, configs[1]);
  receiver_process.startWithRustNetwork(receiver_host);
  const auto receiver_query = receiver->queryClient();
  ASSERT_HAPPENS({45s, 50ms}, [&](auto& ctx) {
    WAIT_EXPECT_EQ(ctx, net::consensusPbftProgress(receiver_query).finalized_period, period);
  });
  const auto actual = (*receiver_query)->consensus_query_pbft_block_hash_by_period(period);
  ASSERT_TRUE(actual.found);
  EXPECT_EQ(actual.hash, expected.hash);
}

TEST_F(NetworkTest, rust_validator_recovers_missing_pillar_votes_from_peer) {
  constexpr PbftPeriod anchor_period = 2;
  constexpr PbftPeriod vote_period = anchor_period + 1;
  auto configs = make_node_cfgs(4, 4, 20);
  auto& config = configs.front();
  config.network.ddos_protection.vote_accepting_periods = 1;
  config.network.ddos_protection.vote_accepting_steps = 3;
  config.genesis.state.dpos.delegation_delay = 1;
  config.genesis.state.hardforks.ficus_hf.block_num = anchor_period;
  config.genesis.state.hardforks.ficus_hf.pillar_blocks_interval = anchor_period;
  const auto application = openSeededApplication(config);
  const auto query = application->queryClient();
  const auto host = startRustNetwork(config, *application);
  const auto status = util::rlp_enc(network::tarcap::StatusPacket{
      PbftPeriod{0}, PbftRound{1}, 0, false,
      network::tarcap::StatusPacket::InitialData{config.genesis.chain_id, config.genesis.genesisHash(), 1, 0, 0, false,
                                                 PbftPeriod{0}}});
  ReferenceTarcapPeer peer(configs[1].getFirstWallet().node_secret, configs[1].network.listen_port, 6,
                           config.getFirstWallet().node_pk, host->listen_port(), status);
  ASSERT_HAPPENS({10s, 20ms}, [&](auto& ctx) {
    peer.poll();
    WAIT_EXPECT_EQ(ctx, host->ready_peers(), 1);
  });

  const auto observed = std::make_shared<std::atomic_uint>(0);
  const auto executor = std::make_shared<util::ThreadPool>(1);
  application->finalizedBlockObserved().subscribe(
      [observed](const FinalizedBlockObservation& block) {
        if (block.period == vote_period) ++*observed;
      },
      executor);
  ConsensusProcess process(application, config);
  process.startWithRustNetwork(host);

  std::set<std::pair<PbftPeriod, PbftRound>> certified;
  blk_hash_t expected_pbft, expected_pillar;
  size_t requests = 0;
  std::set<addr_t> admitted;
  const auto poll = [&] {
    peer.poll();
    for (const auto& packet : peer.takePackets()) {
      if (packet.type == network::kGetPillarVotesBundlePacket) {
        EXPECT_TRUE(expected_pillar);
        EXPECT_EQ(packet.rlp, util::rlp_enc(network::tarcap::GetPillarVotesBundlePacket{vote_period, expected_pillar}));
        ++requests;
      } else if (packet.type == network::kPillarVotesBundlePacket) {
        const auto bundle = util::rlp_dec<network::tarcap::PillarVotesBundlePacket>(dev::RLP(packet.rlp));
        admitted.clear();
        for (const auto& vote : bundle.pillar_votes_bundle.pillar_votes) {
          EXPECT_EQ(vote->getPeriod(), vote_period);
          EXPECT_EQ(vote->getBlockHash(), expected_pillar);
          admitted.insert(vote->getVoterAddr());
        }
      } else if (packet.type == network::kVotePacket) {
        const auto proposal = util::rlp_dec<network::tarcap::VotePacket>(dev::RLP(packet.rlp));
        const auto period = proposal.vote->getPeriod();
        const auto round = proposal.vote->getRound();
        if (!proposal.optional_data || period > vote_period || !certified.emplace(period, round).second) continue;
        const auto& block = proposal.optional_data->pbft_block;
        if (period == vote_period) {
          expected_pbft = block->getBlockHash();
          ASSERT_TRUE(block->getExtraData());
          ASSERT_TRUE(block->getExtraData()->getPillarBlockHash());
          expected_pillar = *block->getExtraData()->getPillarBlockHash();
        }
        // Three equal-weight remote signers certify the validator's proposal independently of pillar voting.
        const VrfPbftMsg message(PbftVoteTypes::cert_vote, period, round, 3);
        for (size_t i = 1; i < configs.size(); ++i) {
          const auto& wallet = configs[i].getFirstWallet();
          auto vote = std::make_shared<PbftVote>(wallet.node_secret, VrfPbftSortition(wallet.vrf_secret, message),
                                                 block->getBlockHash());
          ASSERT_TRUE(peer.send(network::kVotePacket, util::rlp_enc(network::tarcap::VotePacket{vote, {}})));
        }
      }
    }
  };
  ASSERT_HAPPENS({30s, 10ms}, [&](auto& ctx) {
    poll();
    WAIT_EXPECT_GE(ctx, requests, 2);
  });
  const auto still_waiting = [&] {
    EXPECT_EQ(net::consensusPbftProgress(query).finalized_period, anchor_period);
    EXPECT_FALSE((*query)->consensus_query_pbft_block_hash_by_period(vote_period).found);
    EXPECT_EQ(observed->load(), 0);
    EXPECT_EQ(std::string((*query)->consensus_query_pillar_block_json(anchor_period, true)), "null");
  };
  still_waiting();

  const auto bundle = [&](size_t index) {
    auto vote = std::make_shared<PillarVote>(configs[index].getFirstWallet().node_secret, vote_period, expected_pillar);
    return util::rlp_enc(network::tarcap::PillarVotesBundlePacket{{{vote}}});
  };
  const auto lookup = util::rlp_enc(network::tarcap::GetPillarVotesBundlePacket{vote_period, expected_pillar});
  ASSERT_TRUE(peer.send(network::kPillarVotesBundlePacket, bundle(1)));
  ASSERT_TRUE(peer.send(network::kGetPillarVotesBundlePacket, lookup));
  ASSERT_HAPPENS({10s, 10ms}, [&](auto& ctx) {
    poll();
    WAIT_EXPECT_EQ(ctx, admitted.size(), 2);
  });
  EXPECT_TRUE(admitted.contains(config.getFirstWallet().node_addr));
  EXPECT_TRUE(admitted.contains(configs[1].getFirstWallet().node_addr));
  still_waiting();
  ASSERT_TRUE(peer.send(network::kPillarVotesBundlePacket, bundle(2)));
  ASSERT_HAPPENS({15s, 10ms}, [&](auto& ctx) {
    poll();
    WAIT_EXPECT_EQ(ctx, observed->load(), 1);
  });
  const auto finalized = (*query)->consensus_query_pbft_block_hash_by_period(vote_period);
  ASSERT_TRUE(finalized.found);
  EXPECT_EQ(finalized.hash, expected_pbft.asArray());
  const auto stored = util::parse_json(std::string((*query)->consensus_query_pillar_block_json(anchor_period, true)));
  EXPECT_EQ(stored["pillar_block"]["hash"].asString(), "0x" + expected_pillar.toString());
  EXPECT_EQ(stored["signatures"].size(), 3u);
  ASSERT_TRUE(peer.send(network::kPillarVotesBundlePacket, bundle(2)));
  ASSERT_TRUE(peer.send(network::kGetPillarVotesBundlePacket, lookup));
  ASSERT_HAPPENS({10s, 10ms}, [&](auto& ctx) {
    poll();
    WAIT_EXPECT_EQ(ctx, admitted.size(), 3);
  });
  EXPECT_TRUE(admitted.contains(configs[2].getFirstWallet().node_addr));
  process.stop();
  executor->post([] {}).get();
  EXPECT_EQ(observed->load(), 1);
  std::cout << "PILLAR_RECOVERED vote_period=" << vote_period << " pillar=" << expected_pillar
            << " pbft=" << expected_pbft << " requests=" << requests << " verified=" << admitted.size()
            << " finalizations=" << observed->load() << '\n';
}

TEST_F(NetworkTest, rust_socket_gossips_persisted_votes_to_cpp_peers) {
  const auto configs = make_node_cfgs(3, 1, 20);
  const auto& config = configs[0];
  const auto producer = openSeededApplication(config);
  const auto host = startRustNetwork(config, *producer);
  const auto status = util::rlp_enc(network::tarcap::StatusPacket{
      PbftPeriod{0}, PbftRound{1}, 0, false,
      network::tarcap::StatusPacket::InitialData{config.genesis.chain_id, config.genesis.genesisHash(), 1, 0, 0, false,
                                                 PbftPeriod{0}}});
  const auto key = config.getFirstWallet().node_pk;
  ReferenceTarcapPeer v5(configs[1].getFirstWallet().node_secret, configs[1].network.listen_port, 5, key,
                         host->listen_port(), status);
  ReferenceTarcapPeer v6(configs[2].getFirstWallet().node_secret, configs[2].network.listen_port, 6, key,
                         host->listen_port(), status);
  const auto poll = [&] {
    v5.poll();
    v6.poll();
  };
  ASSERT_HAPPENS({10s, 20ms}, [&](auto& ctx) {
    poll();
    WAIT_EXPECT_EQ(ctx, host->ready_peers(), 2);
  });
  ConsensusProcess process(producer, config);
  process.startWithRustNetwork(host);
  std::array<bool, 2> saw_vote{};
  ASSERT_HAPPENS({30s, 20ms}, [&](auto& ctx) {
    poll();
    for (auto [index, peer] : {std::pair{0, &v5}, {1, &v6}}) {
      for (const auto& packet : peer->takePackets()) {
        saw_vote[index] |= packet.type == network::kVotePacket;
      }
    }
    WAIT_EXPECT_TRUE(ctx, (saw_vote[0] && saw_vote[1]));
  });
}

TEST_F(NetworkTest, rust_socket_validators_connect_from_discovery) {
  auto configs = make_node_cfgs(2, 0, 20);
  const auto receiving = openSeededApplication(configs[1]);
  configs[1].network.boot_nodes.clear();
  configs[1].network.public_ip = "127.0.0.1";
  const auto receiving_host = startRustNetwork(configs[1], *receiving, true);

  const auto sending = openSeededApplication(configs[0]);
  const auto& receiver_id = configs[1].getFirstWallet().node_pk;
  configs[0].network.boot_nodes = {{receiver_id.toString(), "127.0.0.1", receiving_host->listen_port()}};
  configs[0].network.trusted_nodes.insert(receiver_id);
  const auto sending_host = startRustNetwork(configs[0], *sending, true);
  ASSERT_HAPPENS({12s, 20ms}, [&](auto& ctx) {
    WAIT_EXPECT_EQ(ctx, sending_host->ready_peers(), 1);
    WAIT_EXPECT_EQ(ctx, receiving_host->ready_peers(), 1);
  });
  const auto nodes = sending_host->nodes();
  ASSERT_EQ(nodes.size(), 1);
  EXPECT_EQ(nodes[0].peer_id, receiver_id.asArray());
  EXPECT_EQ(std::string(nodes[0].address), "127.0.0.1");
  EXPECT_EQ(nodes[0].tcp_port, receiving_host->listen_port());
  EXPECT_EQ(nodes[0].udp_port, receiving_host->listen_port());
}

TEST_F(NetworkTest, rust_socket_validators_discover_via_cpp_bootnode) {
  auto configs = make_node_cfgs(3, 0, 20);
  const auto& boot = configs[2];
  dev::p2p::NetworkConfig network_config("127.0.0.1", boot.network.listen_port, false, true);
  dev::p2p::TaraxaNetworkConfig taraxa_config;
  taraxa_config.is_boot_node = true;
  taraxa_config.chain_id = boot.genesis.chain_id;
  const auto reference = dev::p2p::Host::make(
      "Reference bootnode", [](auto) { return dev::p2p::Host::CapabilityList{}; },
      dev::KeyPair(boot.getFirstWallet().node_secret), network_config, taraxa_config);
  util::ThreadPool discovery(1, true);
  discovery.post_loop({10}, [reference] { reference->do_discov(); });
  for (auto& config : configs) {
    config.network.boot_nodes = {{reference->id().toString(), "127.0.0.1", boot.network.listen_port}};
    config.network.public_ip = "127.0.0.1";
  }
  const auto first = openSeededApplication(configs[0]);
  const auto second = openSeededApplication(configs[1]);
  const auto first_host = startRustNetwork(configs[0], *first, true);
  const auto second_host = startRustNetwork(configs[1], *second, true);
  ASSERT_HAPPENS({35s, 50ms}, [&](auto& ctx) {
    WAIT_EXPECT_EQ(ctx, first_host->ready_peers(), 1);
    WAIT_EXPECT_EQ(ctx, second_host->ready_peers(), 1);
  });
}

TEST_F(NetworkTest, rust_mode_app_can_retry_after_listen_port_is_released) {
  const auto config = make_app_node_cfgs(1, 0, 20).front();
  const auto node = std::static_pointer_cast<App>(create_node(config, false));
  boost::asio::io_context context;
  boost::asio::ip::tcp::acceptor occupied(
      context, {boost::asio::ip::make_address(config.network.listen_ip), config.network.listen_port});
  EXPECT_THROW(node->start(), rust::Error);
  EXPECT_FALSE(node->getNetwork()->isStarted());
  occupied.close();
  ASSERT_NO_THROW(node->start());
  EXPECT_TRUE(node->getNetwork()->isStarted());
  node->stopConsensus();
  const auto previous_host = node->getNetwork()->nativeNetwork();
  node->getNetwork()->stop();
  EXPECT_FALSE(previous_host->is_running());
  ASSERT_NO_THROW(node->getNetwork()->start());
  EXPECT_EQ(node->getNetwork()->listenPort(), config.network.listen_port);
}

TEST_F(NetworkTest, rust_mode_app_teardown_preserves_escaped_consensus_root_queries) {
  const auto node_cfg = make_app_node_cfgs(1, 1, 20).front();
  auto node = create_node(node_cfg, false /*start*/);
  auto application = node->getConsensusApplication();
  std::weak_ptr<ConsensusApplication> weak_application = application;
  const auto status_before_teardown = application->runtimeStatus();

  node.reset();
  const auto status_after_teardown = application->runtimeStatus();
  EXPECT_EQ(status_after_teardown.period, status_before_teardown.period);
  EXPECT_EQ(status_after_teardown.round, status_before_teardown.round);
  EXPECT_EQ(status_after_teardown.step, status_before_teardown.step);

  application.reset();
  EXPECT_TRUE(weak_application.expired());
}
#endif

#ifndef RUSTAXA_ENABLE
TEST_F(NetworkTest, node_pbft_sync) {
  auto node_cfgs = make_node_cfgs(2, 1, 20);
  auto node1 = create_nodes({node_cfgs[0]}, true /*start*/).front();

  // Stop PBFT manager and executor for syncing test
  stopConsensus(node1);

  auto db1 = node1->getDB();
  auto pbft_chain1 = node1->getPbftChain();

  auto dag_genesis = node1->getConfig().genesis.dag_genesis_block.getHash();
  auto sk = node1->getSecretKey();
  auto vrf_sk = node1->getVrfSecretKey();
  SortitionConfig vdf_config(node_cfgs[0].genesis.sortition);
  auto batch = db1->createWriteBatch();

  // generate first PBFT block sample
  blk_hash_t prev_block_hash(0);
  PbftPeriod period = 1;
  addr_t beneficiary(987);

  level_t level = 1;
  vdf_sortition::VdfSortition vdf1(vdf_config, vrf_sk, getRlpBytes(level), 1, 1);
  dev::bytes vdf_msg1 = DagManager::getVdfMessage(dag_genesis, {g_signed_trx_samples[0], g_signed_trx_samples[1]});
  vdf1.computeVdfSolution(vdf_config, vdf_msg1, false);
  auto blk1 = std::make_shared<DagBlock>(
      dag_genesis, 1, vec_blk_t{}, vec_trx_t{g_signed_trx_samples[0]->getHash(), g_signed_trx_samples[1]->getHash()}, 0,
      vdf1, sk);
  node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr<Transaction>(g_signed_trx_samples[0]));
  node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr<Transaction>(g_signed_trx_samples[1]));
  node1->getDagManager()->verifyBlock(blk1);
  node1->getDagManager()->addDagBlock(blk1);

  dev::RLPStream order_stream(1);
  order_stream.appendList(1);
  order_stream << blk1->getHash();

  PbftBlock pbft_block1(prev_block_hash, blk1->getHash(), dev::sha3(order_stream.out()), kNullBlockHash, period,
                        beneficiary, node1->getSecretKey(), {}, {});
  std::vector<std::shared_ptr<PbftVote>> votes_for_pbft_blk1;
  votes_for_pbft_blk1.emplace_back(node1->getVoteManager()->generateVote(
      pbft_block1.getBlockHash(), PbftVoteTypes::cert_vote, 1, 1, 3, node1->getConfig().getFirstWallet()));
  std::cout << "Generate 1 vote for first PBFT block" << std::endl;
  // Add cert votes in DB
  // Add PBFT block in DB

  PeriodData period_data1(std::make_shared<PbftBlock>(pbft_block1), {});
  period_data1.dag_blocks.push_back(blk1);
  period_data1.transactions.push_back(g_signed_trx_samples[0]);
  period_data1.transactions.push_back(g_signed_trx_samples[1]);

  db1->savePeriodData(period_data1, batch);
  // Update period_pbft_block in DB
  // Update pbft chain
  pbft_chain1->updatePbftChain(pbft_block1.getBlockHash(), pbft_block1.getPivotDagBlockHash());
  // Update PBFT chain head block
  blk_hash_t pbft_chain_head_hash = pbft_chain1->getHeadHash();
  std::string pbft_chain_head_str = pbft_chain1->getJsonStr();
  db1->addPbftHeadToBatch(pbft_chain_head_hash, pbft_chain_head_str, batch);
  db1->commitWriteBatch(batch);

  vec_blk_t order1;
  order1.push_back(blk1->getHash());
  {
    std::unique_lock dag_lock(node1->getDagManager()->getDagMutex());
    node1->getDagManager()->setDagBlockOrder(blk1->getHash(), level, order1);
  }

  uint64_t expect_pbft_chain_size = 1;
  EXPECT_EQ(node1->getPbftProgress().finalized_period, expect_pbft_chain_size);

  // generate second PBFT block sample
  prev_block_hash = pbft_block1.getBlockHash();

  level = 2;
  vdf_sortition::VdfSortition vdf2(vdf_config, vrf_sk, getRlpBytes(level), 1, 1);
  dev::bytes vdf_msg2 = DagManager::getVdfMessage(blk1->getHash(), {g_signed_trx_samples[2], g_signed_trx_samples[3]});
  vdf2.computeVdfSolution(vdf_config, vdf_msg2, false);
  auto blk2 = std::make_shared<DagBlock>(
      blk1->getHash(), 2, vec_blk_t{},
      vec_trx_t{g_signed_trx_samples[2]->getHash(), g_signed_trx_samples[3]->getHash()}, 0, vdf2, sk);
  node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr(g_signed_trx_samples[2]));
  node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr(g_signed_trx_samples[3]));
  node1->getDagManager()->verifyBlock(blk2);
  node1->getDagManager()->addDagBlock(blk2);

  batch = db1->createWriteBatch();
  period = 2;
  beneficiary = addr_t(654);
  dev::RLPStream order_stream2(1);
  order_stream2.appendList(1);
  order_stream2 << blk2->getHash();
  PbftBlock pbft_block2(prev_block_hash, blk2->getHash(), dev::sha3(order_stream2.out()), kNullBlockHash, period,
                        beneficiary, node1->getSecretKey(), {}, {});
  std::vector<std::shared_ptr<PbftVote>> votes_for_pbft_blk2;
  votes_for_pbft_blk2.emplace_back(node1->getVoteManager()->generateVoteWithWeight(
      pbft_block2.getBlockHash(), PbftVoteTypes::cert_vote, 2, 1, 3, node1->getConfig().getFirstWallet()));
  std::cout << "Generate 1 vote for second PBFT block" << std::endl;
  // node1 put block2 into pbft chain and store into DB
  // Add cert votes in DB
  // Add PBFT block in DB

  std::cout << "B1 " << pbft_block2.getBlockHash() << std::endl;

  PeriodData period_data2(std::make_shared<PbftBlock>(pbft_block2), votes_for_pbft_blk1);
  period_data2.dag_blocks.push_back(blk2);
  period_data2.transactions.push_back(g_signed_trx_samples[2]);
  period_data2.transactions.push_back(g_signed_trx_samples[3]);

  db1->savePeriodData(period_data2, batch);
  node1->getVoteManager()->addVerifiedVote(votes_for_pbft_blk2[0]);
  db1->replaceTwoTPlusOneVotesToBatch(TwoTPlusOneVotedBlockType::CertVotedBlock, votes_for_pbft_blk2, batch);
  node1->getVoteManager()->resetRewardVotes(2, 1, 3, pbft_block2.getBlockHash(), batch);

  // Update pbft chain
  pbft_chain1->updatePbftChain(pbft_block2.getBlockHash(), pbft_block2.getPivotDagBlockHash());
  // Update PBFT chain head block
  pbft_chain_head_hash = pbft_chain1->getHeadHash();
  pbft_chain_head_str = pbft_chain1->getJsonStr();
  db1->addPbftHeadToBatch(pbft_chain_head_hash, pbft_chain_head_str, batch);
  db1->commitWriteBatch(batch);

  vec_blk_t order2;
  order2.push_back(blk2->getHash());
  {
    std::unique_lock dag_lock(node1->getDagManager()->getDagMutex());
    node1->getDagManager()->setDagBlockOrder(blk2->getHash(), level, order2);
  }

  expect_pbft_chain_size = 2;
  EXPECT_EQ(node1->getPbftProgress().finalized_period, expect_pbft_chain_size);

  auto node2 = create_nodes({node_cfgs[1]}, true /*start*/).front();
  EXPECT_TRUE(wait_connect({node1, node2}));

  std::cout << "Waiting Sync for max 2 minutes..." << std::endl;
  EXPECT_HAPPENS({2min, 100ms}, [&](auto& ctx) {
    WAIT_EXPECT_EQ(ctx, node2->getPbftProgress().finalized_period, expect_pbft_chain_size)
  });
  std::shared_ptr<PbftChain> pbft_chain2 = node2->getPbftChain();
  blk_hash_t second_pbft_block_hash = pbft_chain2->getLastPbftBlockHash();
  EXPECT_EQ(second_pbft_block_hash, pbft_block2.getBlockHash());
  blk_hash_t first_pbft_block_hash = pbft_chain2->getPbftBlockInChain(second_pbft_block_hash).getPrevBlockHash();
  EXPECT_EQ(first_pbft_block_hash, pbft_block1.getBlockHash());
}

TEST_F(NetworkTest, node_pbft_sync_without_enough_votes) {
  auto node_cfgs = make_node_cfgs(2, 1, 20);
  auto node1 = create_nodes({node_cfgs[0]}, true /*start*/).front();

  // Stop PBFT manager and executor for syncing test
  stopConsensus(node1);

  auto db1 = node1->getDB();
  auto pbft_chain1 = node1->getPbftChain();

  auto dag_genesis = node1->getConfig().genesis.dag_genesis_block.getHash();
  auto sk = node1->getSecretKey();
  auto vrf_sk = node1->getVrfSecretKey();
  SortitionConfig vdf_config(node_cfgs[0].genesis.sortition);
  auto batch = db1->createWriteBatch();

  // generate first PBFT block sample
  blk_hash_t prev_block_hash(0);
  PbftPeriod period = 1;
  addr_t beneficiary(876);
  level_t level = 1;
  vdf_sortition::VdfSortition vdf1(vdf_config, vrf_sk, getRlpBytes(level), 1, 1);
  dev::bytes vdf_msg1 = DagManager::getVdfMessage(dag_genesis, {g_signed_trx_samples[0], g_signed_trx_samples[1]});
  vdf1.computeVdfSolution(vdf_config, vdf_msg1, false);
  auto blk1 = std::make_shared<DagBlock>(
      dag_genesis, 1, vec_blk_t{}, vec_trx_t{g_signed_trx_samples[0]->getHash(), g_signed_trx_samples[1]->getHash()}, 0,
      vdf1, sk);
  node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr(g_signed_trx_samples[0]));
  node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr(g_signed_trx_samples[1]));
  node1->getDagManager()->verifyBlock(blk1);
  node1->getDagManager()->addDagBlock(blk1);

  dev::RLPStream order_stream(1);
  order_stream.appendList(1);
  order_stream << blk1->getHash();

  PbftBlock pbft_block1(prev_block_hash, blk1->getHash(), dev::sha3(order_stream.out()), kNullBlockHash, period,
                        beneficiary, node1->getSecretKey(), {}, {});
  const auto pbft_block1_cert_vote =
      node1->getVoteManager()->generateVote(pbft_block1.getBlockHash(), PbftVoteTypes::cert_vote,
                                            pbft_block1.getPeriod(), 1, 3, node1->getConfig().getFirstWallet());
  pbft_block1_cert_vote->calculateWeight(1, 1, 1);
  node1->getVoteManager()->addVerifiedVote(pbft_block1_cert_vote);

  // Add PBFT block in DB
  PeriodData period_data1(std::make_shared<PbftBlock>(pbft_block1), {});
  period_data1.dag_blocks.push_back(blk1);
  period_data1.transactions.push_back(g_signed_trx_samples[0]);
  period_data1.transactions.push_back(g_signed_trx_samples[1]);

  db1->savePeriodData(period_data1, batch);
  // Update pbft chain
  pbft_chain1->updatePbftChain(pbft_block1.getBlockHash(), pbft_block1.getPivotDagBlockHash());
  // Update PBFT chain head block
  blk_hash_t pbft_chain_head_hash = pbft_chain1->getHeadHash();
  std::string pbft_chain_head_str = pbft_chain1->getJsonStr();
  db1->addPbftHeadToBatch(pbft_chain_head_hash, pbft_chain_head_str, batch);
  db1->commitWriteBatch(batch);
  PbftPeriod expect_pbft_chain_size = 1;
  EXPECT_EQ(node1->getPbftProgress().finalized_period, expect_pbft_chain_size);

  // generate second PBFT block sample
  prev_block_hash = pbft_block1.getBlockHash();
  level = 2;
  vdf_sortition::VdfSortition vdf2(vdf_config, vrf_sk, getRlpBytes(level), 1, 1);
  dev::bytes vdf_msg2 = DagManager::getVdfMessage(blk1->getHash(), {g_signed_trx_samples[2], g_signed_trx_samples[3]});
  vdf2.computeVdfSolution(vdf_config, vdf_msg2, false);
  auto blk2 = std::make_shared<DagBlock>(
      blk1->getHash(), 2, vec_blk_t{},
      vec_trx_t{g_signed_trx_samples[2]->getHash(), g_signed_trx_samples[3]->getHash()}, 0, vdf2, sk);
  node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr(g_signed_trx_samples[2]));
  node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr(g_signed_trx_samples[3]));
  node1->getDagManager()->verifyBlock(blk2);
  node1->getDagManager()->addDagBlock(blk2);

  batch = db1->createWriteBatch();
  period = 2;
  beneficiary = addr_t(654);

  dev::RLPStream order_stream2(1);
  order_stream2.appendList(1);
  order_stream2 << blk2->getHash();

  PbftBlock pbft_block2(prev_block_hash, blk2->getHash(), dev::sha3(order_stream2.out()), kNullBlockHash, period,
                        beneficiary, node1->getSecretKey(), {}, {});
  const auto pbft_block2_cert_vote =
      node1->getVoteManager()->generateVote(pbft_block2.getBlockHash(), PbftVoteTypes::cert_vote,
                                            pbft_block2.getPeriod(), 1, 3, node1->getConfig().getFirstWallet());
  pbft_block2_cert_vote->calculateWeight(1, 1, 1);
  node1->getVoteManager()->addVerifiedVote(pbft_block2_cert_vote);

  PeriodData period_data2(std::make_shared<PbftBlock>(pbft_block2), {pbft_block1_cert_vote});
  period_data2.dag_blocks.push_back(blk2);
  period_data2.transactions.push_back(g_signed_trx_samples[2]);
  period_data2.transactions.push_back(g_signed_trx_samples[3]);
  db1->savePeriodData(period_data2, batch);

  // Update pbft chain
  pbft_chain1->updatePbftChain(pbft_block2.getBlockHash(), pbft_block2.getPivotDagBlockHash());
  // Update PBFT chain head block
  pbft_chain_head_hash = pbft_chain1->getHeadHash();
  pbft_chain_head_str = pbft_chain1->getJsonStr();
  db1->addPbftHeadToBatch(pbft_chain_head_hash, pbft_chain_head_str, batch);

  node1->getVoteManager()->resetRewardVotes(pbft_block2.getPeriod(), 1, 3, pbft_block2.getBlockHash(), batch);

  db1->commitWriteBatch(batch);

  expect_pbft_chain_size = 2;
  EXPECT_EQ(node1->getPbftProgress().finalized_period, expect_pbft_chain_size);

  auto node2 = create_nodes({node_cfgs[1]}, true /*start*/).front();
  std::cout << "Waiting Sync for max 1 minutes..." << std::endl;
  for (int i = 0; i < 600; i++) {
    if (node2->getPbftManager()->pbftSyncingPeriod() >= expect_pbft_chain_size) {
      break;
    }
    taraxa::thisThreadSleepForMilliSeconds(100);
  }
  EXPECT_EQ(node2->getPbftManager()->pbftSyncingPeriod(), expect_pbft_chain_size);
}
#endif

// Test PBFT next votes sycning when node is behind of PBFT round with peer
#ifndef RUSTAXA_ENABLE
TEST_F(NetworkTest, pbft_next_votes_sync_in_behind_round) {
  auto node_cfgs = make_node_cfgs(2, 1, 20);

  auto node1 = create_nodes({node_cfgs[0]}, true /*start*/).front();
  auto pbft_mgr1 = node1->getPbftManager();
  auto vote_mgr1 = node1->getVoteManager();
  pbft_mgr1->stop();  // Stop PBFT manager, that will place vote

  auto node2 = create_nodes({node_cfgs[1]}, true /*start*/).front();
  auto pbft_mgr2 = node2->getPbftManager();
  pbft_mgr2->stop();  // Stop PBFT manager, that will place vote

  clearAllVotes({node1, node2});

  // Generate 3 next votes
  PbftVoteTypes type = PbftVoteTypes::next_vote;
  PbftPeriod period = 1;
  PbftRound round = 1;
  pbft_mgr1->setPbftRound(round + 1);

  // Gen 2 votes in second finish step(5) for null block hash as well as some specific hash
  auto null_next_vote =
      vote_mgr1->generateVote(kNullBlockHash, type, period, round, 5, node1->getConfig().getFirstWallet());
  null_next_vote->calculateWeight(1, 1, 1);
  vote_mgr1->addVerifiedVote(null_next_vote);

  auto next_vote = vote_mgr1->generateVote(blk_hash_t(1), type, period, round, 5, node1->getConfig().getFirstWallet());
  next_vote->calculateWeight(1, 1, 1);
  vote_mgr1->addVerifiedVote(next_vote);

  const size_t votes_count = 2;
  EXPECT_EQ(vote_mgr1->getVerifiedVotesSize(), votes_count);

  // Make sure node2 PBFT round is less than node1
  pbft_mgr2->setPbftRound(round);

  // Wait node1 and node2 connect to each other
  wait_connect({node1, node2});

  // Node2 wait for getting votes from node1 by sending status packet
  EXPECT_HAPPENS({10s, 500ms},
                 [&](auto& ctx) { WAIT_EXPECT_EQ(ctx, node2->getVoteManager()->getVerifiedVotesSize(), votes_count) });
}

// Test PBFT next votes syncing when nodes stay at same PBFT round
TEST_F(NetworkTest, pbft_next_votes_sync_in_same_round) {
  const auto node_cfgs = make_node_cfgs(2, 1, 20);

  const auto node1 = create_node(node_cfgs[0], true /*start*/);
  const auto node1_pbft_mgr = node1->getPbftManager();
  const auto node1_vote_mgr = node1->getVoteManager();
  node1_pbft_mgr->stop();

  const auto node2 = create_node(node_cfgs[1], true /*start*/);
  const auto node2_pbft_mgr = node2->getPbftManager();
  const auto node2_vote_mgr = node2->getVoteManager();
  node2_pbft_mgr->stop();

  EXPECT_TRUE(wait_connect({node1, node2}));

  // Clear all votes
  clearAllVotes({node1, node2});

  auto node1_pbft_2t_plus_1 =
      node1_vote_mgr->getPbftTwoTPlusOne(node1->getPbftProgress().finalized_period, PbftVoteTypes::next_vote).value();
  EXPECT_EQ(node1_pbft_2t_plus_1, 1);
  auto node2_pbft_2t_plus_1 =
      node2_vote_mgr->getPbftTwoTPlusOne(node2->getPbftProgress().finalized_period, PbftVoteTypes::next_vote).value();
  EXPECT_EQ(node2_pbft_2t_plus_1, 1);

  // Node1 generate 1 next vote voted at kNullBlockHash
  PbftVoteTypes type = PbftVoteTypes::next_vote;
  PbftPeriod period = 1;
  PbftRound round = 1;
  PbftStep step = 5;

  // Add 1 vote to node1 verified votes
  EXPECT_EQ(node1_vote_mgr->getVerifiedVotesSize(), 0);
  node1_vote_mgr->addVerifiedVote(
      genDummyVote(type, period, round, step, kNullBlockHash, node1_vote_mgr, node1->getConfig().getFirstWallet()));
  node1_vote_mgr->addVerifiedVote(
      genDummyVote(type, period, round, step, blk_hash_t(1), node1_vote_mgr, node1->getConfig().getFirstWallet()));
  EXPECT_EQ(node1_vote_mgr->getVerifiedVotesSize(), 2);

  // Add 1 vote to node2 verified votes
  EXPECT_EQ(node2_vote_mgr->getVerifiedVotesSize(), 0);
  node2_vote_mgr->addVerifiedVote(
      genDummyVote(type, period, round, step, blk_hash_t(1), node2_vote_mgr, node2->getConfig().getFirstWallet()));
  EXPECT_EQ(node2_vote_mgr->getVerifiedVotesSize(), 1);

  // Set both node1 and node2 pbft manager round to 2
  node1->getPbftManager()->setPbftRound(2);
  node2->getPbftManager()->setPbftRound(2);

  // Node 1 broadcast his votes
  node1_pbft_mgr->testBroadcastVotesFunctionality();
  // Node 2 should receive votes from node 1, node 1 has its own 2 votes
  EXPECT_EQ(node1_vote_mgr->getVerifiedVotesSize(), 2);
  EXPECT_HAPPENS({5s, 100ms}, [&](auto& ctx) { WAIT_EXPECT_EQ(ctx, node2_vote_mgr->getVerifiedVotesSize(), 3) });
}
#endif

#ifndef RUSTAXA_ENABLE
// Test creates a DAG on one node and verifies
// that the second node syncs with it and that the resulting
// DAG on the other end is the same
// Unlike the previous tests, this DAG contains blocks with transactions
// and verifies that the sync containing transactions is successful
TEST_F(NetworkTest, node_sync_with_transactions) {
  auto node_cfgs = make_node_cfgs(2, 1, 5);
  auto node1 = create_nodes({node_cfgs[0]}, true /*start*/).front();

  std::vector<DagBlock> blks;
  // Generate DAG blocks
  const auto dag_genesis = node1->getConfig().genesis.dag_genesis_block.getHash();
  const auto sk = node1->getSecretKey();
  const auto vrf_sk = node1->getVrfSecretKey();
  const auto estimation =
      node1->getTransactionManager()
          ->estimateTransactionGas(g_signed_trx_samples[0], node1->getFinalChain()->lastBlockNumber())
          .gas_used;

  SortitionConfig vdf_config(node_cfgs[0].genesis.sortition);
  auto propose_level = 1;
  const auto period_block_hash = node1->getDB()->getPeriodBlockHash(propose_level);
  vdf_sortition::VdfSortition vdf1(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  dev::RLPStream s;
  dev::bytes vdf_msg1 = DagManager::getVdfMessage(dag_genesis, {g_signed_trx_samples[0], g_signed_trx_samples[1]});
  vdf1.computeVdfSolution(vdf_config, vdf_msg1, false);
  auto blk1 = std::make_shared<DagBlock>(
      dag_genesis, propose_level, vec_blk_t{},
      vec_trx_t{g_signed_trx_samples[0]->getHash(), g_signed_trx_samples[1]->getHash()}, 2 * estimation, vdf1, sk);

  propose_level = 2;
  vdf_sortition::VdfSortition vdf2(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  dev::bytes vdf_msg2 = DagManager::getVdfMessage(blk1->getHash(), {g_signed_trx_samples[2]});
  vdf2.computeVdfSolution(vdf_config, vdf_msg2, false);
  auto blk2 = std::make_shared<DagBlock>(blk1->getHash(), propose_level, vec_trx_t{},
                                         vec_trx_t{g_signed_trx_samples[2]->getHash()}, estimation, vdf2, sk);

  propose_level = 3;
  vdf_sortition::VdfSortition vdf3(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  dev::bytes vdf_msg3 = DagManager::getVdfMessage(blk2->getHash(), {g_signed_trx_samples[3]});
  vdf3.computeVdfSolution(vdf_config, vdf_msg3, false);
  auto blk3 = std::make_shared<DagBlock>(blk2->getHash(), propose_level, vec_trx_t{},
                                         vec_trx_t{g_signed_trx_samples[3]->getHash()}, estimation, vdf3, sk);

  propose_level = 4;
  vdf_sortition::VdfSortition vdf4(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  dev::bytes vdf_msg4 = DagManager::getVdfMessage(blk3->getHash(), {g_signed_trx_samples[4]});
  vdf4.computeVdfSolution(vdf_config, vdf_msg4, false);
  auto blk4 = std::make_shared<DagBlock>(blk3->getHash(), propose_level, vec_trx_t{},
                                         vec_trx_t{g_signed_trx_samples[4]->getHash()}, estimation, vdf4, sk);

  propose_level = 5;
  vdf_sortition::VdfSortition vdf5(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  dev::bytes vdf_msg5 = DagManager::getVdfMessage(blk4->getHash(), {g_signed_trx_samples[5], g_signed_trx_samples[6],
                                                                    g_signed_trx_samples[7], g_signed_trx_samples[8]});
  vdf5.computeVdfSolution(vdf_config, vdf_msg5, false);
  auto blk5 =
      std::make_shared<DagBlock>(blk4->getHash(), propose_level, vec_trx_t{},
                                 vec_trx_t{g_signed_trx_samples[5]->getHash(), g_signed_trx_samples[6]->getHash(),
                                           g_signed_trx_samples[7]->getHash(), g_signed_trx_samples[8]->getHash()},
                                 4 * estimation, vdf5, sk);

  propose_level = 6;
  vdf_sortition::VdfSortition vdf6(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  dev::bytes vdf_msg6 = DagManager::getVdfMessage(blk5->getHash(), {g_signed_trx_samples[9]});
  vdf6.computeVdfSolution(vdf_config, vdf_msg6, false);
  auto blk6 = std::make_shared<DagBlock>(blk5->getHash(), propose_level, vec_trx_t{blk4->getHash(), blk3->getHash()},
                                         vec_trx_t{g_signed_trx_samples[9]->getHash()}, estimation, vdf6, sk);

  node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr(g_signed_trx_samples[0]));
  node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr(g_signed_trx_samples[1]));
  EXPECT_EQ(node1->getDagManager()->verifyBlock(std::move(blk1)).first, DagManager::VerifyBlockReturnType::Verified);
  node1->getDagManager()->addDagBlock(blk1);
  node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr(g_signed_trx_samples[2]));
  EXPECT_EQ(node1->getDagManager()->verifyBlock(std::move(blk2)).first, DagManager::VerifyBlockReturnType::Verified);
  node1->getDagManager()->addDagBlock(blk2);
  node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr(g_signed_trx_samples[3]));
  EXPECT_EQ(node1->getDagManager()->verifyBlock(std::move(blk3)).first, DagManager::VerifyBlockReturnType::Verified);
  node1->getDagManager()->addDagBlock(blk3);
  node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr(g_signed_trx_samples[4]));
  EXPECT_EQ(node1->getDagManager()->verifyBlock(std::move(blk4)).first, DagManager::VerifyBlockReturnType::Verified);
  node1->getDagManager()->addDagBlock(blk4);
  node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr(g_signed_trx_samples[5]));
  node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr(g_signed_trx_samples[6]));
  node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr(g_signed_trx_samples[7]));
  node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr(g_signed_trx_samples[8]));
  EXPECT_EQ(node1->getDagManager()->verifyBlock(std::move(blk5)).first, DagManager::VerifyBlockReturnType::Verified);
  node1->getDagManager()->addDagBlock(blk5);
  node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr(g_signed_trx_samples[9]));
  EXPECT_EQ(node1->getDagManager()->verifyBlock(std::move(blk6)).first, DagManager::VerifyBlockReturnType::Verified);
  node1->getDagManager()->addDagBlock(blk6);
  // To make sure blocks are stored before starting node 2
  taraxa::thisThreadSleepForMilliSeconds(1000);

  EXPECT_GT(node1->getDagManager()->getNumVerticesInDag().first, 6);
  EXPECT_GT(node1->getDagManager()->getNumEdgesInDag().first, 7);

  auto node2 = create_nodes({node_cfgs[1]}, true /*start*/).front();

  std::cout << "Waiting Sync for up to 20000 milliseconds ..." << std::endl;
  wait({20s, 100ms}, [&](auto& ctx) {
    WAIT_EXPECT_EQ(ctx, node2->getDagManager()->getNumVerticesInDag().first,
                   node1->getDagManager()->getNumVerticesInDag().first)
  });
  EXPECT_EQ(node2->getDagManager()->getNumEdgesInDag().first, node1->getDagManager()->getNumEdgesInDag().first);
}

// Test creates a complex DAG on one node and verifies
// that the second node syncs with it and that the resulting
// DAG on the other end is the same
TEST_F(NetworkTest, node_sync2) {
  auto node_cfgs = make_node_cfgs(2, 1, 5);
  auto node1 = create_nodes({node_cfgs[0]}, true /*start*/).front();

  std::vector<std::shared_ptr<DagBlock>> blks;
  // Generate DAG blocks
  const auto dag_genesis = node1->getConfig().genesis.dag_genesis_block.getHash();
  const auto sk = node1->getSecretKey();
  const auto vrf_sk = node1->getVrfSecretKey();
  const SortitionConfig vdf_config(node_cfgs[0].genesis.sortition);
  const auto transactions = samples::createSignedTrxSamples(0, 25, sk);
  const auto estimation = node1->getTransactionManager()
                              ->estimateTransactionGas(transactions[0], node1->getFinalChain()->lastBlockNumber())
                              .gas_used;
  // DAG block1
  auto propose_level = 1;
  const auto period_block_hash = node1->getDB()->getPeriodBlockHash(propose_level);
  vdf_sortition::VdfSortition vdf1(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  dev::bytes vdf_msg = DagManager::getVdfMessage(dag_genesis, {transactions[0], transactions[1]});
  vdf1.computeVdfSolution(vdf_config, vdf_msg, false);
  auto blk1 = std::make_shared<DagBlock>(dag_genesis, propose_level, vec_blk_t{},
                                         vec_trx_t{transactions[0]->getHash(), transactions[1]->getHash()},
                                         2 * estimation, vdf1, sk);
  SharedTransactions tr1({transactions[0], transactions[1]});
  // DAG block2
  propose_level = 1;
  vdf_sortition::VdfSortition vdf2(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  vdf_msg = DagManager::getVdfMessage(dag_genesis, {transactions[2], transactions[3]});
  vdf2.computeVdfSolution(vdf_config, vdf_msg, false);
  auto blk2 = std::make_shared<DagBlock>(dag_genesis, propose_level, vec_blk_t{},
                                         vec_trx_t{transactions[2]->getHash(), transactions[3]->getHash()},
                                         2 * estimation, vdf2, sk);
  SharedTransactions tr2({transactions[2], transactions[3]});
  // DAG block3
  propose_level = 2;
  vdf_sortition::VdfSortition vdf3(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  vdf_msg = DagManager::getVdfMessage(blk1->getHash(), {transactions[4], transactions[5]});
  vdf3.computeVdfSolution(vdf_config, vdf_msg, false);
  auto blk3 = std::make_shared<DagBlock>(blk1->getHash(), propose_level, vec_blk_t{},
                                         vec_trx_t{transactions[4]->getHash(), transactions[5]->getHash()},
                                         2 * estimation, vdf3, sk);
  SharedTransactions tr3({transactions[4], transactions[5]});
  // DAG block4
  propose_level = 3;
  vdf_sortition::VdfSortition vdf4(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  vdf_msg = DagManager::getVdfMessage(blk3->getHash(), {transactions[6], transactions[7]});
  vdf4.computeVdfSolution(vdf_config, vdf_msg, false);
  auto blk4 = std::make_shared<DagBlock>(blk3->getHash(), propose_level, vec_blk_t{},
                                         vec_trx_t{transactions[6]->getHash(), transactions[7]->getHash()},
                                         2 * estimation, vdf4, sk);
  SharedTransactions tr4({transactions[6], transactions[7]});
  // DAG block5
  propose_level = 2;
  vdf_sortition::VdfSortition vdf5(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  vdf_msg = DagManager::getVdfMessage(blk2->getHash(), {transactions[8], transactions[9]});
  vdf5.computeVdfSolution(vdf_config, vdf_msg, false);
  auto blk5 = std::make_shared<DagBlock>(blk2->getHash(), propose_level, vec_blk_t{},
                                         vec_trx_t{transactions[8]->getHash(), transactions[9]->getHash()},
                                         2 * estimation, vdf5, sk);
  SharedTransactions tr5({transactions[8], transactions[9]});
  // DAG block6
  propose_level = 2;
  vdf_sortition::VdfSortition vdf6(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  vdf_msg = DagManager::getVdfMessage(blk1->getHash(), {transactions[10], transactions[11]});
  vdf6.computeVdfSolution(vdf_config, vdf_msg, false);
  auto blk6 = std::make_shared<DagBlock>(blk1->getHash(), propose_level, vec_blk_t{},
                                         vec_trx_t{transactions[10]->getHash(), transactions[11]->getHash()},
                                         2 * estimation, vdf6, sk);
  SharedTransactions tr6({transactions[10], transactions[11]});
  // DAG block7
  propose_level = 3;
  vdf_sortition::VdfSortition vdf7(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  vdf_msg = DagManager::getVdfMessage(blk6->getHash(), {transactions[12], transactions[13]});
  vdf7.computeVdfSolution(vdf_config, vdf_msg, false);
  auto blk7 = std::make_shared<DagBlock>(blk6->getHash(), propose_level, vec_blk_t{},
                                         vec_trx_t{transactions[12]->getHash(), transactions[13]->getHash()},
                                         2 * estimation, vdf7, sk);
  SharedTransactions tr7({transactions[12], transactions[13]});
  // DAG block8
  propose_level = 4;
  vdf_sortition::VdfSortition vdf8(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  vdf_msg = DagManager::getVdfMessage(blk1->getHash(), {transactions[14], transactions[15]});
  vdf8.computeVdfSolution(vdf_config, vdf_msg, false);
  auto blk8 = std::make_shared<DagBlock>(blk1->getHash(), propose_level, vec_blk_t{blk7->getHash()},
                                         vec_trx_t{transactions[14]->getHash(), transactions[15]->getHash()},
                                         2 * estimation, vdf8, sk);
  SharedTransactions tr8({transactions[14], transactions[15]});
  // DAG block9
  propose_level = 2;
  vdf_sortition::VdfSortition vdf9(vdf_config, vrf_sk, VrfSortitionBase::makeVrfInput(propose_level, period_block_hash),
                                   1, 1);
  vdf_msg = DagManager::getVdfMessage(blk1->getHash(), {transactions[16], transactions[17]});
  vdf9.computeVdfSolution(vdf_config, vdf_msg, false);
  auto blk9 = std::make_shared<DagBlock>(blk1->getHash(), propose_level, vec_blk_t{},
                                         vec_trx_t{transactions[16]->getHash(), transactions[17]->getHash()},
                                         2 * estimation, vdf9, sk);
  SharedTransactions tr9({transactions[16], transactions[17]});
  // DAG block10
  propose_level = 5;
  vdf_sortition::VdfSortition vdf10(vdf_config, vrf_sk,
                                    VrfSortitionBase::makeVrfInput(propose_level, period_block_hash), 1, 1);
  vdf_msg = DagManager::getVdfMessage(blk8->getHash(), {transactions[18], transactions[19]});
  vdf10.computeVdfSolution(vdf_config, vdf_msg, false);
  auto blk10 = std::make_shared<DagBlock>(blk8->getHash(), propose_level, vec_blk_t{},
                                          vec_trx_t{transactions[18]->getHash(), transactions[19]->getHash()},
                                          2 * estimation, vdf10, sk);
  SharedTransactions tr10({transactions[18], transactions[19]});
  // DAG block11
  propose_level = 3;
  vdf_sortition::VdfSortition vdf11(vdf_config, vrf_sk,
                                    VrfSortitionBase::makeVrfInput(propose_level, period_block_hash), 1, 1);
  vdf_msg = DagManager::getVdfMessage(blk3->getHash(), {transactions[20], transactions[21]});
  vdf11.computeVdfSolution(vdf_config, vdf_msg, false);
  auto blk11 = std::make_shared<DagBlock>(blk3->getHash(), propose_level, vec_blk_t{},
                                          vec_trx_t{transactions[20]->getHash(), transactions[21]->getHash()},
                                          2 * estimation, vdf11, sk);
  SharedTransactions tr11({transactions[20], transactions[21]});
  // DAG block12
  propose_level = 3;
  vdf_sortition::VdfSortition vdf12(vdf_config, vrf_sk,
                                    VrfSortitionBase::makeVrfInput(propose_level, period_block_hash), 1, 1);
  vdf_msg = DagManager::getVdfMessage(blk5->getHash(), {transactions[22], transactions[23]});
  vdf12.computeVdfSolution(vdf_config, vdf_msg, false);
  auto blk12 = std::make_shared<DagBlock>(blk5->getHash(), propose_level, vec_blk_t{},
                                          vec_trx_t{transactions[22]->getHash(), transactions[23]->getHash()},
                                          2 * estimation, vdf12, sk);
  SharedTransactions tr12({transactions[22], transactions[23]});

  blks.push_back(blk1);
  blks.push_back(blk2);
  blks.push_back(blk3);
  blks.push_back(blk4);
  blks.push_back(blk5);
  blks.push_back(blk6);
  blks.push_back(blk7);
  blks.push_back(blk8);
  blks.push_back(blk9);
  blks.push_back(blk10);
  blks.push_back(blk11);
  blks.push_back(blk12);

  std::vector<SharedTransactions> trxs;
  trxs.push_back(tr1);
  trxs.push_back(tr2);
  trxs.push_back(tr3);
  trxs.push_back(tr4);
  trxs.push_back(tr5);
  trxs.push_back(tr6);
  trxs.push_back(tr7);
  trxs.push_back(tr8);
  trxs.push_back(tr9);
  trxs.push_back(tr10);
  trxs.push_back(tr11);
  trxs.push_back(tr12);

  for (size_t i = 0; i < blks.size(); ++i) {
    for (auto t : trxs[i]) node1->getTransactionManager()->insertValidatedTransaction(std::move(t));
    node1->getDagManager()->verifyBlock(std::move(blks[i]));
    node1->getDagManager()->addDagBlock(blks[i]);
  }

  auto node2 = create_nodes({node_cfgs[1]}, true /*start*/).front();

  EXPECT_HAPPENS({10s, 100ms}, [&](auto& ctx) {
    WAIT_EXPECT_LT(ctx, 12, node1->getDagManager()->getNumVerticesInDag().first)
    WAIT_EXPECT_LT(ctx, 12, node1->getDagManager()->getNumEdgesInDag().first)
  });

  EXPECT_HAPPENS({50s, 300ms}, [&](auto& ctx) {
    WAIT_EXPECT_EQ(ctx, node1->getDagManager()->getNumVerticesInDag().first,
                   node2->getDagManager()->getNumVerticesInDag().first)
    WAIT_EXPECT_EQ(ctx, node1->getDagManager()->getNumEdgesInDag().first,
                   node2->getDagManager()->getNumEdgesInDag().first)
  });
}

// Test creates new transactions on one node and verifies
// that the second node receives the transactions
TEST_F(NetworkTest, node_transaction_sync) {
  auto node_cfgs = make_node_cfgs(2);
  auto nodes = launch_nodes(node_cfgs);
  auto& node1 = nodes[0];
  auto& node2 = nodes[1];

  for (auto t : *g_signed_trx_samples) node1->getTransactionManager()->insertValidatedTransaction(std::shared_ptr(t));

  std::cout << "Waiting Sync for 2000 milliseconds ..." << std::endl;
  taraxa::thisThreadSleepForMilliSeconds(2000);

  for (auto const& t : *g_signed_trx_samples) {
    EXPECT_TRUE(node2->getTransactionManager()->getTransaction(t->getHash()) != nullptr);
    if (node2->getTransactionManager()->getTransaction(t->getHash()) != nullptr) {
      EXPECT_EQ(*t, *node2->getTransactionManager()->getTransaction(t->getHash()));
    }
  }
}

TEST_F(NetworkTest, transaction_gossip_selection) {
  class TestTransactionPacketHandler : public network::tarcap::TransactionPacketHandler {
   public:
    TestTransactionPacketHandler(std::shared_ptr<network::tarcap::PeersState> peers_state)
        : TransactionPacketHandler({}, peers_state, {}, {}, {}) {}
    std::vector<
        std::pair<std::shared_ptr<network::tarcap::TaraxaPeer>, std::pair<SharedTransactions, std::vector<trx_hash_t>>>>
    public_transactionsToSendToPeers(std::vector<SharedTransactions> transactions) {
      auto res = transactionsToSendToPeers(std::move(transactions));
      for (auto account : res) {
        for (auto t : account.second.first) {
          account.first->markTransactionAsKnown(t->getHash());
        }
      }
      return res;
    }
  };

  FullNodeConfig conf;
  dev::KeyPair node_key1 = dev::KeyPair::create();
  dev::KeyPair node_key2 = dev::KeyPair::create();
  dev::KeyPair node_key3 = dev::KeyPair::create();
  dev::p2p::NodeID node_id1(node_key1.pub());
  dev::p2p::NodeID node_id2(node_key2.pub());
  dev::p2p::NodeID node_id3(node_key3.pub());
  addr_t node_addr1(node_key1.address());
  addr_t node_addr2(node_key2.address());

  auto peers_state = std::make_shared<network::tarcap::PeersState>(std::weak_ptr<dev::p2p::Host>(), FullNodeConfig());
  peers_state->addPendingPeer(node_id1, {});
  auto peer1 = peers_state->getPendingPeer(node_id1);

  peers_state->setPeerAsReadyToSendMessages(node_id1, peer1);

  TestTransactionPacketHandler tph(peers_state);
  auto trxs_node1_under = samples::createSignedTrxSamples(1, kMaxTransactionsInPacket - 1, node_key1.secret(), {});
  auto trxs_node1_at = samples::createSignedTrxSamples(1, kMaxTransactionsInPacket, node_key1.secret(), {});
  auto trxs_node1_over = samples::createSignedTrxSamples(1, kMaxTransactionsInPacket + 1, node_key1.secret(), {});
  auto trxs_node1_at_hash_limit =
      samples::createSignedTrxSamples(1, kMaxTransactionsInPacket + kMaxHashesInPacket, node_key1.secret(), {});
  auto trxs_node1_over_hash_limit =
      samples::createSignedTrxSamples(1, kMaxTransactionsInPacket + kMaxHashesInPacket + 1, node_key1.secret(), {});

  auto trxs_node2_under = samples::createSignedTrxSamples(1, kMaxTransactionsInPacket - 1, node_key2.secret(), {});
  auto trxs_node2_at = samples::createSignedTrxSamples(1, kMaxTransactionsInPacket, node_key2.secret(), {});
  auto trxs_node2_over = samples::createSignedTrxSamples(1, kMaxTransactionsInPacket + 1, node_key2.secret(), {});
  auto trxs_node2_at_hash_limit =
      samples::createSignedTrxSamples(1, kMaxTransactionsInPacket + kMaxHashesInPacket, node_key2.secret(), {});
  auto trxs_node2_over_hash_limit =
      samples::createSignedTrxSamples(1, kMaxTransactionsInPacket + kMaxHashesInPacket + 1, node_key2.secret(), {});

  std::vector<SharedTransactions> trxs;

  // Test 1 node under the max transactions limit
  // Expect all transactions included in first call, second should have none
  {
    trxs.push_back(trxs_node1_under);
    auto trx_peers = tph.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 1);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket - 1);
    EXPECT_EQ(trx_peers[0].second.second.size(), 0);
    trx_peers = tph.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 0);
  }

  // Test 1 node at the max transactions limit
  // Expect all transactions included in first call, second should have none
  {
    peer1->resetKnownCaches();
    trxs.clear();
    trxs.push_back(trxs_node1_at);
    auto trx_peers = tph.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 1);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), 0);
    trx_peers = tph.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 0);
  }

  // Test 1 node over the max transactions limit
  // Expect kMaxTransactionsInPacket transactions included in first call, second should have 1
  {
    peer1->resetKnownCaches();
    trxs.clear();
    trxs.push_back(trxs_node1_over);
    auto trx_peers = tph.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 1);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), 1);
    trx_peers = tph.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 1);
    EXPECT_EQ(trx_peers[0].second.first.size(), 1);
    EXPECT_EQ(trx_peers[0].second.second.size(), 0);
  }

  // Test 1 node at the hash transactions limit
  // Expect kMaxTransactionsInPacket included, check hashes count
  {
    peer1->resetKnownCaches();
    trxs.clear();
    trxs.push_back(trxs_node1_at_hash_limit);
    auto trx_peers = tph.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 1);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), kMaxHashesInPacket);
    trx_peers = tph.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 1);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), kMaxHashesInPacket - kMaxTransactionsInPacket);
  }

  // Test 1 node over the hash transactions limit
  // Expect kMaxTransactionsInPacket included, check hashes count
  {
    peer1->resetKnownCaches();
    trxs.clear();
    trxs.push_back(trxs_node1_over_hash_limit);
    auto trx_peers = tph.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 1);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), kMaxHashesInPacket);
    trx_peers = tph.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 1);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), kMaxHashesInPacket - kMaxTransactionsInPacket + 1);
  }

  // Same test as above with two peers
  peers_state->addPendingPeer(node_id2, {});
  auto peer2 = peers_state->getPendingPeer(node_id2);
  peers_state->setPeerAsReadyToSendMessages(node_id2, peer2);
  TestTransactionPacketHandler tph2(peers_state);

  // Expect all transactions included in first call, second should have none
  {
    peer1->resetKnownCaches();
    peer2->resetKnownCaches();
    trxs.clear();
    trxs.push_back(trxs_node1_under);
    auto trx_peers = tph2.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 2);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket - 1);
    EXPECT_EQ(trx_peers[0].second.second.size(), 0);
    EXPECT_EQ(trx_peers[1].second.first.size(), kMaxTransactionsInPacket - 1);
    EXPECT_EQ(trx_peers[1].second.second.size(), 0);
    trx_peers = tph2.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 0);
  }

  // Expect all transactions included in first call, second should have none
  {
    peer1->resetKnownCaches();
    peer2->resetKnownCaches();
    trxs.clear();
    trxs.push_back(trxs_node1_at);
    auto trx_peers = tph2.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 2);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), 0);
    EXPECT_EQ(trx_peers[1].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[1].second.second.size(), 0);
    trx_peers = tph2.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 0);
  }

  // Expect kMaxTransactionsInPacket transactions included in first call, second should have 1
  {
    peer1->resetKnownCaches();
    peer2->resetKnownCaches();
    trxs.clear();
    trxs.push_back(trxs_node1_over);
    auto trx_peers = tph2.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 2);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), 1);
    EXPECT_EQ(trx_peers[1].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[1].second.second.size(), 1);
    trx_peers = tph2.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 2);
    EXPECT_EQ(trx_peers[1].second.first.size(), 1);
    EXPECT_EQ(trx_peers[1].second.second.size(), 0);
    EXPECT_EQ(trx_peers[1].second.first.size(), 1);
    EXPECT_EQ(trx_peers[1].second.second.size(), 0);
  }

  // Expect kMaxTransactionsInPacket included, check hashes count
  {
    peer1->resetKnownCaches();
    peer2->resetKnownCaches();
    trxs.clear();
    trxs.push_back(trxs_node1_at_hash_limit);
    auto trx_peers = tph2.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 2);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), kMaxHashesInPacket);
    EXPECT_EQ(trx_peers[1].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[1].second.second.size(), kMaxHashesInPacket);
    trx_peers = tph2.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 2);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), kMaxHashesInPacket - kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[1].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[1].second.second.size(), kMaxHashesInPacket - kMaxTransactionsInPacket);
  }

  // Expect kMaxTransactionsInPacket included, check hashes count
  {
    peer1->resetKnownCaches();
    peer2->resetKnownCaches();
    trxs.clear();
    trxs.push_back(trxs_node1_over_hash_limit);
    auto trx_peers = tph2.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 2);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), kMaxHashesInPacket);
    EXPECT_EQ(trx_peers[1].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[1].second.second.size(), kMaxHashesInPacket);
    trx_peers = tph2.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 2);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), kMaxHashesInPacket - kMaxTransactionsInPacket + 1);
    EXPECT_EQ(trx_peers[1].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[1].second.second.size(), kMaxHashesInPacket - kMaxTransactionsInPacket + 1);
  }

  // Test with three peers and multiple accounts transactions
  peers_state->addPendingPeer(node_id3, {});
  auto peer3 = peers_state->getPendingPeer(node_id3);
  peers_state->setPeerAsReadyToSendMessages(node_id3, peer3);
  TestTransactionPacketHandler tph3(peers_state);

  {
    peer1->resetKnownCaches();
    peer2->resetKnownCaches();
    peer3->resetKnownCaches();
    trxs.clear();
    trxs.push_back(trxs_node1_under);
    trxs.push_back(trxs_node2_under);
    auto trx_peers = tph3.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 3);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), kMaxTransactionsInPacket - 2);
    EXPECT_EQ(trx_peers[1].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[1].second.second.size(), kMaxTransactionsInPacket - 2);
    EXPECT_EQ(trx_peers[2].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[2].second.second.size(), kMaxTransactionsInPacket - 2);

    EXPECT_EQ(trx_peers[0].second.first[0]->getSender(), node_addr1);
    EXPECT_EQ(trx_peers[1].second.first[0]->getSender(), node_addr1);
    EXPECT_EQ(trx_peers[2].second.first[0]->getSender(), node_addr1);
    trx_peers = tph3.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 3);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket - 2);
    EXPECT_EQ(trx_peers[0].second.second.size(), 0);
    EXPECT_EQ(trx_peers[1].second.first.size(), kMaxTransactionsInPacket - 2);
    EXPECT_EQ(trx_peers[1].second.second.size(), 0);
    EXPECT_EQ(trx_peers[2].second.first.size(), kMaxTransactionsInPacket - 2);
    EXPECT_EQ(trx_peers[2].second.second.size(), 0);
    EXPECT_EQ(trx_peers[0].second.first[0]->getSender(), node_addr2);
    EXPECT_EQ(trx_peers[1].second.first[0]->getSender(), node_addr2);
    EXPECT_EQ(trx_peers[2].second.first[0]->getSender(), node_addr2);
  }

  {
    peer1->resetKnownCaches();
    peer2->resetKnownCaches();
    peer3->resetKnownCaches();
    trxs.clear();
    trxs.push_back(trxs_node1_at);
    trxs.push_back(trxs_node2_at);
    auto trx_peers = tph3.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 3);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[1].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[1].second.second.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[2].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[2].second.second.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.first[0]->getSender(), node_addr1);
    EXPECT_EQ(trx_peers[1].second.first[0]->getSender(), node_addr2);
    EXPECT_EQ(trx_peers[2].second.first[0]->getSender(), node_addr1);
    trx_peers = tph3.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 3);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), 0);
    EXPECT_EQ(trx_peers[1].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[1].second.second.size(), 0);
    EXPECT_EQ(trx_peers[2].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[2].second.second.size(), 0);
    EXPECT_EQ(trx_peers[0].second.first[0]->getSender(), node_addr2);
    EXPECT_EQ(trx_peers[1].second.first[0]->getSender(), node_addr1);
    EXPECT_EQ(trx_peers[2].second.first[0]->getSender(), node_addr2);
  }

  // Test 1 node over the max transactions limit
  // Expect kMaxTransactionsInPacket transactions included in first call, second should have 1
  {
    peer1->resetKnownCaches();
    peer2->resetKnownCaches();
    peer3->resetKnownCaches();
    trxs.clear();
    trxs.push_back(trxs_node1_over);
    trxs.push_back(trxs_node2_over);
    auto trx_peers = tph3.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 3);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), kMaxTransactionsInPacket + 2);
    EXPECT_EQ(trx_peers[1].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[1].second.second.size(), kMaxTransactionsInPacket + 2);
    EXPECT_EQ(trx_peers[2].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[2].second.second.size(), kMaxTransactionsInPacket + 2);
    EXPECT_EQ(trx_peers[0].second.first[0]->getSender(), node_addr1);
    EXPECT_EQ(trx_peers[1].second.first[0]->getSender(), node_addr2);
    EXPECT_EQ(trx_peers[2].second.first[0]->getSender(), node_addr1);
    trx_peers = tph3.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 3);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), 2);
    EXPECT_EQ(trx_peers[1].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[1].second.second.size(), 2);
    EXPECT_EQ(trx_peers[2].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[2].second.second.size(), 2);
    EXPECT_EQ(trx_peers[0].second.first[0]->getSender(), node_addr1);
    EXPECT_EQ(trx_peers[1].second.first[0]->getSender(), node_addr1);
    EXPECT_EQ(trx_peers[2].second.first[0]->getSender(), node_addr2);
  }

  // Test 1 node at the hash transactions limit
  // Expect kMaxTransactionsInPacket included, check hashes count
  {
    peer1->resetKnownCaches();
    peer2->resetKnownCaches();
    peer3->resetKnownCaches();
    trxs.clear();
    trxs.push_back(trxs_node1_at_hash_limit);
    trxs.push_back(trxs_node2_at_hash_limit);
    auto trx_peers = tph3.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 3);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), kMaxHashesInPacket);
    EXPECT_EQ(trx_peers[1].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[1].second.second.size(), kMaxHashesInPacket);
    EXPECT_EQ(trx_peers[2].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[2].second.second.size(), kMaxHashesInPacket);
    EXPECT_EQ(trx_peers[0].second.first[0]->getSender(), node_addr1);
    EXPECT_EQ(trx_peers[1].second.first[0]->getSender(), node_addr2);
    EXPECT_EQ(trx_peers[2].second.first[0]->getSender(), node_addr1);
    trx_peers = tph3.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 3);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), kMaxHashesInPacket);
    EXPECT_EQ(trx_peers[1].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[1].second.second.size(), kMaxHashesInPacket);
    EXPECT_EQ(trx_peers[2].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[2].second.second.size(), kMaxHashesInPacket);
    EXPECT_EQ(trx_peers[0].second.first[0]->getSender(), node_addr1);
    EXPECT_EQ(trx_peers[1].second.first[0]->getSender(), node_addr2);
    EXPECT_EQ(trx_peers[2].second.first[0]->getSender(), node_addr1);
  }

  // Test 1 node over the hash transactions limit
  // Expect kMaxTransactionsInPacket included, check hashes count
  {
    peer1->resetKnownCaches();
    peer2->resetKnownCaches();
    peer3->resetKnownCaches();
    trxs.clear();
    trxs.push_back(trxs_node1_over_hash_limit);
    trxs.push_back(trxs_node2_over_hash_limit);
    auto trx_peers = tph3.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 3);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), kMaxHashesInPacket);
    EXPECT_EQ(trx_peers[1].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[1].second.second.size(), kMaxHashesInPacket);
    EXPECT_EQ(trx_peers[2].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[2].second.second.size(), kMaxHashesInPacket);
    EXPECT_EQ(trx_peers[0].second.first[0]->getSender(), node_addr1);
    EXPECT_EQ(trx_peers[1].second.first[0]->getSender(), node_addr2);
    EXPECT_EQ(trx_peers[2].second.first[0]->getSender(), node_addr1);
    trx_peers = tph3.public_transactionsToSendToPeers(trxs);
    EXPECT_EQ(trx_peers.size(), 3);
    EXPECT_EQ(trx_peers[0].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[0].second.second.size(), kMaxHashesInPacket);
    EXPECT_EQ(trx_peers[1].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[1].second.second.size(), kMaxHashesInPacket);
    EXPECT_EQ(trx_peers[2].second.first.size(), kMaxTransactionsInPacket);
    EXPECT_EQ(trx_peers[2].second.second.size(), kMaxHashesInPacket);
    EXPECT_EQ(trx_peers[0].second.first[0]->getSender(), node_addr1);
    EXPECT_EQ(trx_peers[1].second.first[0]->getSender(), node_addr2);
    EXPECT_EQ(trx_peers[2].second.first[0]->getSender(), node_addr1);
  }
}

// Test creates multiple nodes and creates new transactions in random time
// intervals on randomly selected nodes It verifies that the blocks created from
// these transactions which get created on random nodes are synced and the
// resulting DAG is the same on all nodes
TEST_F(NetworkTest, node_full_sync) {
  constexpr auto numberOfNodes = 5;
  auto node_cfgs = make_node_cfgs(numberOfNodes, 1, 20);
  auto nodes = launch_nodes(slice(node_cfgs, 0, numberOfNodes - 1));

  std::random_device dev;
  std::mt19937 rng(dev());
  std::uniform_int_distribution<std::mt19937::result_type> distTransactions(1, 20);
  std::uniform_int_distribution<std::mt19937::result_type> distNodes(0, numberOfNodes - 2);  // range [0, 3]

  int num_of_trxs = 50;
  auto trxs = samples::createSignedTrxSamples(0, num_of_trxs, g_secret);
  for (auto i = 0; i < num_of_trxs; ++i) {
    nodes[distNodes(rng)]->getTransactionManager()->insertValidatedTransaction(std::move(trxs[i]));
    thisThreadSleepForMilliSeconds(distTransactions(rng));
  }
  ASSERT_EQ(num_of_trxs, 50);  // 50 transactions

  std::cout << "Waiting Sync ..." << std::endl;

  wait({60s, 100ms}, [&](auto& ctx) {
    // Check 4 nodes syncing
    for (int j = 1; j < numberOfNodes - 1; j++) {
      WAIT_EXPECT_EQ(ctx, nodes[j]->getDagManager()->getNumVerticesInDag().first,
                     nodes[0]->getDagManager()->getNumVerticesInDag().first);
      WAIT_EXPECT_EQ(ctx, nodes[j]->getPbftProgress().non_empty_finalized_periods,
                     nodes[0]->getPbftProgress().non_empty_finalized_periods);
    }
  });

  bool dag_synced = true;
  auto node0_vertices = nodes[0]->getDagManager()->getNumVerticesInDag().first;
  std::cout << "node0 vertices " << node0_vertices << std::endl;
  for (int i(1); i < numberOfNodes - 1; i++) {
    const auto node_vertices = nodes[i]->getDagManager()->getNumVerticesInDag().first;
    std::cout << "node" << i << " vertices " << node_vertices << std::endl;
    if (node_vertices != node0_vertices) {
      dag_synced = false;
    }
  }
  // When last level have more than 1 DAG blocks, send a dummy transaction to converge DAG
  if (!dag_synced) {
    std::cout << "Send dummy trx" << std::endl;
    auto dummy_trx = std::make_shared<Transaction>(num_of_trxs++, 0, 1000000000, TEST_TX_GAS_LIMIT, bytes(),
                                                   nodes[0]->getSecretKey(), nodes[0]->getAddress());
    // broadcast dummy transaction
    nodes[0]->getTransactionManager()->insertTransaction(dummy_trx);

    wait({60s, 100ms}, [&](auto& ctx) {
      // Check 4 nodes syncing
      for (int j = 1; j < numberOfNodes - 1; j++) {
        WAIT_EXPECT_EQ(ctx, nodes[j]->getDagManager()->getNumVerticesInDag().first,
                       nodes[0]->getDagManager()->getNumVerticesInDag().first);
        WAIT_EXPECT_EQ(ctx, nodes[j]->getPbftProgress().non_empty_finalized_periods,
                       nodes[0]->getPbftProgress().non_empty_finalized_periods);
      }
    });
  }

  EXPECT_GT(nodes[0]->getDagManager()->getNumVerticesInDag().first, 0);
  for (int i(1); i < numberOfNodes - 1; i++) {
    std::cout << "Index i " << i << std::endl;
    EXPECT_GT(nodes[i]->getDagManager()->getNumVerticesInDag().first, 0);
    EXPECT_EQ(nodes[i]->getDagManager()->getNumVerticesInDag().first,
              nodes[0]->getDagManager()->getNumVerticesInDag().first);
    EXPECT_EQ(nodes[i]->getDagManager()->getNumVerticesInDag().first, nodes[i]->getDB()->getDagBlocksCount());
    EXPECT_EQ(nodes[i]->getDagManager()->getNumEdgesInDag().first, nodes[0]->getDagManager()->getNumEdgesInDag().first);
  }

  // Bootstrapping node5 join the network
  nodes.emplace_back(create_node(node_cfgs[numberOfNodes - 1], true /*start*/));
  EXPECT_TRUE(wait_connect(nodes));

  std::cout << "Waiting Sync for node5..." << std::endl;
  wait({60s, 100ms}, [&](auto& ctx) {
    // Check 5 nodes DAG syncing
    for (int j = 1; j < numberOfNodes; j++) {
      if (ctx.fail_if(nodes[j]->getDagManager()->getNumVerticesInDag().first !=
                      nodes[0]->getDagManager()->getNumVerticesInDag().first)) {
        return;
      }
    }
  });

  dag_synced = true;
  node0_vertices = nodes[0]->getDagManager()->getNumVerticesInDag().first;
  std::cout << "node0 vertices " << node0_vertices << std::endl;
  for (int i(1); i < numberOfNodes; i++) {
    auto node_vertices = nodes[i]->getDagManager()->getNumVerticesInDag().first;
    std::cout << "node" << i << " vertices " << node_vertices << std::endl;
    if (node_vertices != node0_vertices) {
      dag_synced = false;
    }
  }
  // When last level have more than 1 DAG blocks, send a dummy transaction to converge DAG
  if (!dag_synced) {
    std::cout << "Send dummy trx" << std::endl;
    auto dummy_trx = std::make_shared<Transaction>(num_of_trxs++, 0, 1000000000, TEST_TX_GAS_LIMIT, bytes(),
                                                   nodes[0]->getSecretKey(), nodes[0]->getAddress());
    // broadcast dummy transaction
    nodes[0]->getTransactionManager()->insertTransaction(dummy_trx);

    wait({60s, 100ms}, [&](auto& ctx) {
      // Check all 5 nodes DAG syncing
      for (int j = 1; j < numberOfNodes; j++) {
        WAIT_EXPECT_EQ(ctx, nodes[j]->getDagManager()->getNumVerticesInDag().first,
                       nodes[0]->getDagManager()->getNumVerticesInDag().first);
        WAIT_EXPECT_EQ(ctx, nodes[j]->getPbftProgress().non_empty_finalized_periods,
                       nodes[0]->getPbftProgress().non_empty_finalized_periods);
      }
    });
  }

  EXPECT_GT(nodes[0]->getDagManager()->getNumVerticesInDag().first, 0);
  for (int i = 0; i < numberOfNodes; i++) {
    std::cout << "Index i " << i << std::endl;
    EXPECT_GT(nodes[i]->getDagManager()->getNumVerticesInDag().first, 0);
    EXPECT_EQ(nodes[i]->getDagManager()->getNumVerticesInDag().first,
              nodes[0]->getDagManager()->getNumVerticesInDag().first);
    EXPECT_EQ(nodes[i]->getDagManager()->getNumVerticesInDag().first, nodes[i]->getDB()->getDagBlocksCount());
    EXPECT_EQ(nodes[i]->getDagManager()->getNumEdgesInDag().first, nodes[0]->getDagManager()->getNumEdgesInDag().first);
  }

  // Write any DAG diff
  for (int i = 1; i < numberOfNodes; i++) {
    uint64_t level = 1;
    while (true) {
      auto blocks1 = nodes[0]->getDB()->getDagBlocksAtLevel(level, 1);
      auto blocks2 = nodes[i]->getDB()->getDagBlocksAtLevel(level, 1);
      if (blocks1.size() != blocks2.size()) {
        std::cout << "DIFF at level %lu: " << level << std::endl;
        for (auto b : blocks1) printf(" %s", b->getHash().toString().c_str());
        printf("\n");
        for (auto b : blocks2) printf(" %s", b->getHash().toString().c_str());
        printf("\n");
      }
      if (blocks1.size() == 0 && blocks2.size() == 0) break;
      level++;
    }
  }

  // This checks for any duplicate transaction in consecutive blocks
  std::map<blk_hash_t, std::set<trx_hash_t>> trxHist;
  uint64_t level = 1;
  while (true) {
    auto blocks1 = nodes[0]->getDB()->getDagBlocksAtLevel(level, 1);
    for (auto b : blocks1) {
      for (auto t : trxHist[b->getPivot()]) trxHist[b->getHash()].insert(t);
      for (auto tip : b->getTips()) {
        for (auto t : trxHist[tip]) trxHist[b->getHash()].insert(t);
      }
      for (auto t : b->getTrxs()) {
        if (trxHist[b->getHash()].count(t) > 0) {
          printf("FOUND DUPLICATE TRANSACTION %s\n", t.toString().c_str());
          EXPECT_TRUE(false);
        }
        trxHist[b->getHash()].insert(t);
      }
    }
    if (blocks1.size() == 0) break;
    level++;
  }
}

TEST_F(NetworkTest, suspicious_packets) {
  network::tarcap::TaraxaPeer peer;
  // Verify that after 50000 reported suspicious packets true is returned
  for (int i = 0; i < 50000; i++) {
    EXPECT_FALSE(peer.reportSuspiciousPacket());
  }
  EXPECT_TRUE(peer.reportSuspiciousPacket());

  // This part of unit tests is commented out since it takes about one minute to actually test, run it if there are
  // any issues with this functionality

  /*thisThreadSleepForSeconds(60);
  for (int i = 0; i < 1000; i++) {
    EXPECT_FALSE(peer.reportSuspiciousPacket());
  }
  EXPECT_TRUE(peer.reportSuspiciousPacket());*/
}

TEST_F(NetworkTest, dag_syncing_limit) {
  network::tarcap::TaraxaPeer peer1, peer2;
  const uint64_t dag_sync_limit = 60;

  EXPECT_TRUE(peer1.dagSyncingAllowed());
  peer1.peer_dag_synced_ = true;
  peer1.peer_dag_synced_time_ =
      std::chrono::duration_cast<std::chrono::seconds>(std::chrono::system_clock::now().time_since_epoch()).count();
  EXPECT_FALSE(peer1.dagSyncingAllowed());
  peer1.peer_dag_synced_time_ =
      std::chrono::duration_cast<std::chrono::seconds>(
          (std::chrono::system_clock::now() - std::chrono::seconds(dag_sync_limit - 1)).time_since_epoch())
          .count();
  EXPECT_FALSE(peer1.dagSyncingAllowed());
  peer1.peer_dag_synced_time_ =
      std::chrono::duration_cast<std::chrono::seconds>(
          (std::chrono::system_clock::now() - std::chrono::seconds(dag_sync_limit + 1)).time_since_epoch())
          .count();
  EXPECT_TRUE(peer1.dagSyncingAllowed());

  EXPECT_TRUE(peer2.requestDagSyncingAllowed());
  peer2.peer_requested_dag_syncing_ = true;
  peer2.peer_requested_dag_syncing_time_ =
      std::chrono::duration_cast<std::chrono::seconds>(std::chrono::system_clock::now().time_since_epoch()).count();
  EXPECT_FALSE(peer2.requestDagSyncingAllowed());
  peer2.peer_requested_dag_syncing_time_ =
      std::chrono::duration_cast<std::chrono::seconds>(
          (std::chrono::system_clock::now() - std::chrono::seconds(dag_sync_limit - 1)).time_since_epoch())
          .count();
  EXPECT_FALSE(peer2.requestDagSyncingAllowed());
  peer2.peer_requested_dag_syncing_time_ =
      std::chrono::duration_cast<std::chrono::seconds>(
          (std::chrono::system_clock::now() - std::chrono::seconds(dag_sync_limit + 1)).time_since_epoch())
          .count();
  EXPECT_TRUE(peer2.requestDagSyncingAllowed());
}

TEST_F(NetworkTest, peer_cache_test) {
  const uint64_t max_cache_size = 200000;
  const uint64_t delete_step = 1000;
  const uint64_t max_block_to_keep_in_cache = 10;
  ExpirationBlockNumberCache<trx_hash_t> known_transactions_with_block_number(max_cache_size, delete_step,
                                                                              max_block_to_keep_in_cache);
  ExpirationCache<trx_hash_t> known_transactions(max_cache_size, delete_step);
  for (uint64_t block_number = 1; block_number < 1000; block_number++) {
    // Each block insert 2000 transactions
    const uint64_t transactions_in_block = 2000;
    for (uint64_t i = 0; i < transactions_in_block; i++) {
      known_transactions_with_block_number.insert(trx_hash_t(block_number * transactions_in_block + i), block_number);
      known_transactions.insert(trx_hash_t(block_number * transactions_in_block + i));
    }
    uint64_t number_of_insertion = block_number * transactions_in_block;
    uint64_t expected_known_transactions = std::min(number_of_insertion, max_cache_size);
    EXPECT_EQ(known_transactions.size(), expected_known_transactions);
    uint64_t expected_known_transactions_with_block_number =
        std::min(number_of_insertion, (max_block_to_keep_in_cache + 1) * transactions_in_block);
    EXPECT_EQ(known_transactions_with_block_number.size(), expected_known_transactions_with_block_number);
  }
}

#endif

#ifndef RUSTAXA_ENABLE
TEST_F(NetworkTest, pbft_sync_packet_rlp_encoding) {
  auto node_cfgs = make_node_cfgs(1, 1, 5);
  auto nodes = create_nodes(node_cfgs, true);
  auto blocks_to_check = 10;

  wait({30s, 100ms}, [&](auto& ctx) {
    auto pdr = nodes[0]->getDB()->getPeriodDataRaw(blocks_to_check);
    WAIT_EXPECT_NE(ctx, pdr.size(), 0);
  });

  for (int i = 1; i <= blocks_to_check; i++) {
    auto raw_data = nodes[0]->getDB()->getPeriodDataRaw(i);
    ASSERT_NE(raw_data.size(), 0);

    auto raw_packet = std::make_shared<network::tarcap::PbftSyncPacketRaw>(true, raw_data);

    auto encoded = util::rlp_enc(raw_packet);
    auto decoded = util::rlp_dec<network::tarcap::PbftSyncPacket>(dev::RLP(encoded));

    auto encoded_orig = util::rlp_enc(decoded);

    EXPECT_EQ(encoded, encoded_orig);
  }
}
#endif

}  // namespace taraxa::core_tests

using namespace taraxa;
int main(int argc, char** argv) {
  taraxa::static_init();
  auto logging = logger::createDefaultLoggingConfig();
  logging.verbosity = logger::Verbosity::Error;

  addr_t node_addr;
  logger::InitLogging(logging, node_addr);

  ::testing::InitGoogleTest(&argc, argv);
  return RUN_ALL_TESTS();
}
