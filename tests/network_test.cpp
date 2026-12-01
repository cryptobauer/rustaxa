#include "network/network.hpp"

#include <gtest/gtest.h>

#include <atomic>
#include <chrono>
#include <future>
#include <iostream>
#include <thread>
#include <vector>

#include "app/app.hpp"
#include "common/init.hpp"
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
#include "network/consensus_network_api.hpp"
#include "network/tarcap/packets/latest/get_pillar_votes_bundle_packet.hpp"
#include "network/tarcap/packets/latest/pillar_vote_packet.hpp"
#include "network/tarcap/packets/latest/pillar_votes_bundle_packet.hpp"
#include "network/tarcap/packets/latest/transaction_packet.hpp"
#include "network/tarcap/packets/latest/vote_packet.hpp"
#include "network/tarcap/packets/latest/votes_bundle_packet.hpp"
#include "rust/consensus/seeded_application.hpp"
#endif
#include "network/tarcap/packets/latest/pbft_sync_packet.hpp"
#include "network/tarcap/packets_handlers/interface/pillar_vote_packet_handler.hpp"
#ifndef RUSTAXA_ENABLE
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
  static void sendPacket(Network& sender, const Network& receiver, network::SubprotocolPacketType packet_type,
                         dev::bytes packet_rlp) {
    sender.host_->send(receiver.getNodeId(), network::tarcap::TARAXA_CAPABILITY_NAME, packet_type,
                       std::move(packet_rlp));
  }

  static void sendTransactionPacket(Network& sender, const Network& receiver, dev::bytes packet_rlp) {
    sendPacket(sender, receiver, network::SubprotocolPacketType::kTransactionPacket, std::move(packet_rlp));
  }

  static void closeConnection(Network& sender, const Network& receiver) {
    sender.host_->disconnect(receiver.getNodeId(), dev::p2p::UserReason);
  }

  static std::pair<uint32_t, uint64_t> transactionSource(Network& receiver, const dev::p2p::NodeID& node_id) {
    const auto& [lane, capability] = *receiver.tarcaps_.begin();
    const auto& peers = capability->getPeersState();
    const std::shared_lock lock(peers->peers_mutex_);
    return {lane, peers->sessions_.at(node_id).id};
  }

  static std::unique_lock<std::mutex> lockTransactionLane(Network& receiver, uint32_t lane) {
    return receiver.rust_consensus_network_api_->lockTransportLane(lane);
  }

  static std::shared_ptr<network::tarcap::TaraxaPeer> peerForVersion(const Network& receiver, uint32_t version,
                                                                     const dev::p2p::NodeID& node_id) {
    return receiver.tarcaps_.at(version)->getPeersState()->getPeer(node_id);
  }

  static bool peerIsMalicious(const Network& receiver, const dev::p2p::NodeID& node_id) {
    return receiver.tarcaps_.begin()->second->getPeersState()->is_peer_malicious(node_id);
  }

  static network::PbftSyncRequestOutcome probePbftSyncRequest(network::ConsensusNetworkApi& api, uint32_t version,
                                                              const std::array<uint8_t, 64>& peer_id,
                                                              const dev::bytes& bytes, uint64_t source_id,
                                                              const network::PbftSyncRequestExecutor& executor) {
    auto packet = api.retainIngressPacket(version, network::kGetPbftSyncPacket, peer_id, 0, bytes);
    if (!packet) {
      throw std::runtime_error("Unable to retain the PBFT sync test request");
    }
    packet->setSourceId(source_id);
    return api.servePbftSyncRequest(*packet, peer_id, [] { return true; }, executor).value();
  }

  static network::ConsensusNetworkApi& networkApi(Network& receiver) { return *receiver.rust_consensus_network_api_; }

  static std::optional<uint64_t> queueTransactionPacket(Network& receiver, const dev::p2p::NodeID& node_id,
                                                        uint32_t lane, uint64_t session_id, const dev::bytes& encoded) {
    network::threadpool::PacketData packet(network::SubprotocolPacketType::kTransactionPacket, node_id, {});
    packet.retained_ingress_ = receiver.rust_consensus_network_api_->retainIngressPacket(
        lane, network::SubprotocolPacketType::kTransactionPacket, node_id.asArray(), session_id, encoded);
    if (!packet.retained_ingress_) {
      return {};
    }
    return receiver.packets_tp_->push({lane, std::move(packet)});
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
    explicit TestPillarVotePacketHandler(std::shared_ptr<network::tarcap::PeersState> peers_state
#ifdef RUSTAXA_ENABLE
                                         ,
                                         network::ConsensusNetworkApiShared consensus_network_api
#endif
                                         )
        : IPillarVotePacketHandler({}, std::move(peers_state), {},
#ifndef RUSTAXA_ENABLE
                                   {},
#else
                                   std::move(consensus_network_api), 0,
#endif
                                   {}, "") {
    }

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
#ifdef RUSTAXA_ENABLE
  const auto node_cfgs = make_node_cfgs(1, 1, 5);
  const auto nodes = create_nodes(node_cfgs, true);
  auto consensus_network_api = std::make_shared<network::ConsensusNetworkApi>(nodes.front()->getConsensusApplication());
  TestPillarVotePacketHandler handler(std::move(peers_state), std::move(consensus_network_api));
#else
  TestPillarVotePacketHandler handler(std::move(peers_state));
#endif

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
  std::filesystem::remove_all(node_cfgs[0].net_file_path());
  std::filesystem::remove_all(node_cfgs[1].net_file_path());
  std::filesystem::remove_all(node_cfgs[2].net_file_path());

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

  auto nodes = launch_nodes({node_cfgs[0], node_cfgs[1]});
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

  TransactionClient client(nodes[0]);
  const auto submitted = client.coinTransfer(addr(), 1, true);
  ASSERT_EQ(submitted.stage, TransactionClient::TransactionStage::executed);
  const auto transaction_hash = submitted.trx->getHash();
  const auto peer_query = nodes[1]->getConsensusApplication()->queryClient();

  EXPECT_HAPPENS({60s, 100ms}, [&](auto& ctx) {
    const auto transaction = (*peer_query)->consensus_query_transaction_by_hash(transaction_hash.asArray());
    WAIT_EXPECT_TRUE(ctx, transaction.found && transaction.location_found)
  });
}

TEST_F(NetworkTest, rust_mode_transaction_packet_reaches_peer_admission) {
  auto configs = make_app_node_cfgs(2, 0, 20);
  configs[1].network.peer_blacklist_timeout = 1;
  auto nodes = launch_nodes(configs);
  ASSERT_TRUE(wait_connect(nodes));
  const auto sender = nodes[0]->getNetwork();
  const auto receiver = nodes[1]->getNetwork();
  const auto sending_peer = receiver->getPeer(sender->getNodeId());
  ASSERT_TRUE(sending_peer);
  const auto query = nodes[1]->getConsensusApplication()->queryClient();
  ASSERT_TRUE(query);

  const addr_t destination("3333333333333333333333333333333333333333");
  const auto signed_transaction = [&](uint64_t nonce) {
    return std::make_shared<Transaction>(nonce, 1, 1000000000, TEST_TX_GAS_LIMIT, dev::bytes{},
                                         nodes[0]->getSecretKey(), destination, configs[0].genesis.chain_id);
  };
  const auto transaction = signed_transaction(1);
  const auto hash = transaction->getHash();
  ASSERT_EQ((*query)->consensus_query_live_transaction_status().queue_size, 0);
  ASSERT_FALSE(sending_peer->isTransactionKnown(hash));
  sendTransactionPacket(*sender, *receiver, util::rlp_enc(network::tarcap::TransactionPacket{{transaction}, {}}));

  EXPECT_HAPPENS({10s, 20ms}, [&](auto& ctx) {
    const auto status = (*query)->consensus_query_live_transaction_status();
    WAIT_EXPECT_TRUE(ctx, (status.queue_size == 1 && sending_peer->isTransactionKnown(hash)))
  });

  sendTransactionPacket(*sender, *receiver, {0xc0});
  EXPECT_HAPPENS({10s, 20ms},
                 [&](auto& ctx) { WAIT_EXPECT_NE(ctx, receiver->getPeer(sender->getNodeId()), sending_peer) });
  EXPECT_HAPPENS({30s, 50ms}, [&](auto& ctx) {
    const auto current = receiver->getPeer(sender->getNodeId());
    WAIT_EXPECT_TRUE(ctx, (current && current != sending_peer && sender->getPeer(receiver->getNodeId())))
  });
  const auto replacement = receiver->getPeer(sender->getNodeId());
  ASSERT_TRUE(replacement);
  ASSERT_NE(replacement, sending_peer);

  const auto next = signed_transaction(2);
  const auto next_hash = next->getHash();
  ASSERT_FALSE(replacement->isTransactionKnown(next_hash));
  sendTransactionPacket(*sender, *receiver, util::rlp_enc(network::tarcap::TransactionPacket{{next}, {}}));
  EXPECT_HAPPENS({10s, 20ms}, [&](auto& ctx) {
    const auto status = (*query)->consensus_query_live_transaction_status();
    WAIT_EXPECT_TRUE(ctx, (status.queue_size == 2 && replacement->isTransactionKnown(next_hash)))
  });
}

TEST_F(NetworkTest, rust_mode_queued_transactions_do_not_reach_replacement_session) {
  auto configs = make_app_node_cfgs(2, 0, 20);
  auto nodes = launch_nodes(configs);
  ASSERT_TRUE(wait_connect(nodes));
  const auto sender = nodes[0]->getNetwork();
  const auto receiver = nodes[1]->getNetwork();
  const auto sender_id = sender->getNodeId();
  const auto old_peer = receiver->getPeer(sender_id);
  ASSERT_TRUE(old_peer);
  const auto [lane, old_session] = transactionSource(*receiver, sender_id);
  auto lane_lock = lockTransactionLane(*receiver, lane);

  const auto transaction = std::make_shared<Transaction>(1, 1, 1000000000, TEST_TX_GAS_LIMIT, dev::bytes{},
                                                         nodes[0]->getSecretKey(), addr(), configs[0].genesis.chain_id);
  const auto encoded = util::rlp_enc(network::tarcap::TransactionPacket{{transaction}, {}});
  ASSERT_TRUE(queueTransactionPacket(*receiver, sender_id, lane, old_session, encoded));
  ASSERT_TRUE(queueTransactionPacket(*receiver, sender_id, lane, old_session, {0xc0}));

  closeConnection(*sender, *receiver);
  EXPECT_HAPPENS({30s, 50ms}, [&](auto& ctx) {
    const auto current = receiver->getPeer(sender_id);
    WAIT_EXPECT_TRUE(ctx, (current && current != old_peer && sender->getPeer(receiver->getNodeId())))
  });
  const auto replacement = receiver->getPeer(sender_id);
  ASSERT_TRUE(replacement);
  ASSERT_NE(replacement, old_peer);
  const auto [new_lane, new_session] = transactionSource(*receiver, sender_id);
  ASSERT_EQ(new_lane, lane);
  ASSERT_NE(old_session, new_session);
  lane_lock.unlock();

  const auto active = std::make_shared<Transaction>(1, 2, 1000000000, TEST_TX_GAS_LIMIT, dev::bytes{},
                                                    nodes[0]->getSecretKey(), addr(), configs[0].genesis.chain_id);
  const auto query = nodes[1]->getConsensusApplication()->queryClient();
  ASSERT_TRUE(query);
  sendTransactionPacket(*sender, *receiver, util::rlp_enc(network::tarcap::TransactionPacket{{active}, {}}));
  EXPECT_HAPPENS({10s, 20ms}, [&](auto& ctx) {
    const auto status = (*query)->consensus_query_live_transaction_status();
    WAIT_EXPECT_TRUE(ctx, (status.queue_size == 1 && replacement->isTransactionKnown(active->getHash())))
  });
  EXPECT_FALSE(old_peer->isTransactionKnown(transaction->getHash()));
  EXPECT_FALSE(replacement->isTransactionKnown(transaction->getHash()));
  EXPECT_EQ(receiver->getPeer(sender_id), replacement);
}

TEST_F(NetworkTest, rust_mode_retained_control_packets_reject_malformed_input) {
  for (const auto packet_type :
       {network::SubprotocolPacketType::kStatusPacket, network::SubprotocolPacketType::kGetNextVotesSyncPacket,
        network::SubprotocolPacketType::kGetPillarVotesBundlePacket, network::SubprotocolPacketType::kGetPbftSyncPacket,
        network::SubprotocolPacketType::kGetDagSyncPacket, network::SubprotocolPacketType::kDagSyncPacket,
        network::SubprotocolPacketType::kVotePacket, network::SubprotocolPacketType::kVotesBundlePacket,
        network::SubprotocolPacketType::kPillarVotePacket, network::SubprotocolPacketType::kPillarVotesBundlePacket,
        network::SubprotocolPacketType::kDagBlockPacket}) {
    SCOPED_TRACE(static_cast<unsigned>(packet_type));
    auto nodes = launch_nodes(make_app_node_cfgs(2, 0, 20));
    ASSERT_TRUE(wait_connect(nodes));
    auto sender = nodes[0]->getNetwork();
    auto receiver = nodes[1]->getNetwork();
    const auto sender_id = sender->getNodeId();
    const auto peer = receiver->getPeer(sender_id);
    ASSERT_TRUE(peer);

    sendPacket(*sender, *receiver, packet_type, {0xc0});
    ASSERT_HAPPENS({10s, 20ms}, [&](auto& ctx) { WAIT_EXPECT_NE(ctx, receiver->getPeer(sender_id), peer) });
    sender.reset();
    receiver.reset();
    nodes.clear();
    CleanupDirs();
  }
}

TEST_F(NetworkTest, rust_mode_invalid_pillar_vote_request_reports_and_disconnects) {
  auto nodes = launch_nodes(make_app_node_cfgs(2, 0, 20));
  ASSERT_TRUE(wait_connect(nodes));
  const auto sender = nodes[0]->getNetwork();
  const auto receiver = nodes[1]->getNetwork();
  const auto sender_id = sender->getNodeId();
  const auto peer = receiver->getPeer(sender_id);
  ASSERT_TRUE(peer);
  ASSERT_FALSE(peerIsMalicious(*receiver, sender_id));

  const auto encoded = util::rlp_enc(network::tarcap::GetPillarVotesBundlePacket{PbftPeriod{0}, blk_hash_t{1}});
  sendPacket(*sender, *receiver, network::kGetPillarVotesBundlePacket, encoded);
  ASSERT_HAPPENS({10s, 20ms}, [&](auto& ctx) { WAIT_EXPECT_NE(ctx, receiver->getPeer(sender_id), peer) });
  EXPECT_TRUE(peerIsMalicious(*receiver, sender_id));
}

TEST_F(NetworkTest, rust_mode_malformed_proposal_bundle_disconnects_sync_source) {
  auto nodes = launch_nodes(make_app_node_cfgs(2, 0, 20));
  ASSERT_TRUE(wait_connect(nodes));
  const auto sender = nodes[0]->getNetwork();
  const auto receiver = nodes[1]->getNetwork();
  const auto sender_id = sender->getNodeId();
  const auto peer = receiver->getPeer(sender_id);
  ASSERT_TRUE(peer);

  const auto sync = networkApi(*receiver).beginPbftSync(
      {.start = true,
       .now_ms = static_cast<uint64_t>(
           std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now().time_since_epoch())
               .count()),
       .candidates = {
           {.peer_id = sender_id.asArray(), .pbft_chain_size = 2, .peer_dag_synced = true, .dag_sync_allowed = true}}});
  ASSERT_TRUE(sync.started) << sync.error_code;
  ASSERT_FALSE(sync.deep_syncing);
  sendPacket(*sender, *receiver, network::kPbftBlocksBundlePacket, {0xc1, 0x80});
  ASSERT_HAPPENS({10s, 20ms}, [&](auto& ctx) { WAIT_EXPECT_NE(ctx, receiver->getPeer(sender_id), peer) });
  EXPECT_TRUE(peerIsMalicious(*receiver, sender_id));
}

TEST_F(NetworkTest, rust_mode_v5_peer_passes_status_and_admits_transaction) {
  class VersionFivePeer final : public dev::p2p::CapabilityFace {
   public:
    explicit VersionFivePeer(dev::bytes status) : status_(std::move(status)) {}

    std::string name() const override { return network::tarcap::TARAXA_CAPABILITY_NAME; }
    unsigned version() const override { return 5; }
    unsigned messageCount() const override { return network::kPacketCount; }
    std::string packetTypeToString(unsigned id) const override {
      return network::convertPacketTypeToString(static_cast<network::SubprotocolPacketType>(id));
    }
    void onConnect(std::weak_ptr<dev::p2p::Session> session, dev::u256 const&) override {
      if (const auto connection = session.lock()) {
        connection->send(name(), network::kStatusPacket, dev::bytes(status_));
      }
    }
    void onDisconnect(const dev::p2p::NodeID&) override {}
    void interpretCapabilityPacket(std::weak_ptr<dev::p2p::Session>, unsigned, dev::RLP const&) override {}

   private:
    dev::bytes status_;
  };

  const auto configs = make_app_node_cfgs(2, 0, 20);
  const auto receiver = create_node(configs[1], true);
  const auto receiver_network = receiver->getNetwork();
  auto status = networkApi(*receiver_network).buildStatusPacket({.initial = true});
  ASSERT_EQ(status.status, 0);
  ASSERT_FALSE(status.packet_rlp.empty());
  dev::p2p::TaraxaNetworkConfig taraxa_config;
  taraxa_config.chain_id = configs[0].genesis.chain_id;
  const auto sender = dev::p2p::Host::make(
      "Taraxa v5 test peer",
      [capability = std::make_shared<VersionFivePeer>(std::move(status.packet_rlp))](auto) {
        return dev::p2p::Host::CapabilityList{capability};
      },
      dev::KeyPair(configs[0].getFirstWallet().node_secret),
      dev::p2p::NetworkConfig("127.0.0.1", configs[0].network.listen_port, false, true), taraxa_config);
  util::ThreadPool poller(1, true);
  poller.post_loop({10}, [sender] { sender->do_work(); });
  sender->addNode(dev::p2p::Node(receiver_network->getNodeId(),
                                 dev::p2p::NodeIPEndpoint(bi::make_address("127.0.0.1"), configs[1].network.listen_port,
                                                          configs[1].network.listen_port)));
  ASSERT_HAPPENS({15s, 20ms},
                 [&](auto& ctx) { WAIT_EXPECT_TRUE(ctx, peerForVersion(*receiver_network, 5, sender->id())) });
  ASSERT_FALSE(peerForVersion(*receiver_network, 6, sender->id()));
  const auto peer = peerForVersion(*receiver_network, 5, sender->id());
  ASSERT_TRUE(peer);
  const auto transaction = std::make_shared<Transaction>(
      1, 1, 1000000000, TEST_TX_GAS_LIMIT, dev::bytes{}, configs[0].getFirstWallet().node_secret,
      addr_t("3333333333333333333333333333333333333333"), configs[0].genesis.chain_id);
  const auto encoded = util::rlp_enc(network::tarcap::TransactionPacket{{transaction}, {}});
  sender->send(receiver_network->getNodeId(), network::tarcap::TARAXA_CAPABILITY_NAME, network::kTransactionPacket,
               encoded);
  const auto query = receiver->getConsensusApplication()->queryClient();
  ASSERT_TRUE(query);
  EXPECT_HAPPENS({10s, 20ms}, [&](auto& ctx) {
    const auto result = (*query)->consensus_query_live_transaction_status();
    WAIT_EXPECT_TRUE(ctx, (result.queue_size == 1 && peer->isTransactionKnown(transaction->getHash())))
  });
}

TEST_F(NetworkTest, rust_mode_retained_transaction_packet_reports_ordered_effects) {
  const auto configs = make_app_node_cfgs(2, 0, 20);
  auto nodes = launch_nodes(configs);
  ASSERT_TRUE(wait_connect(nodes));
  const auto sender = nodes[0]->getNetwork();
  const auto receiver = nodes[1]->getNetwork();
  const auto [lane, session_id] = transactionSource(*receiver, sender->getNodeId());
  const auto query = nodes[1]->getConsensusApplication()->queryClient();
  ASSERT_TRUE(query);
  const addr_t destination("3333333333333333333333333333333333333333");
  const auto signed_transaction = [&](uint64_t nonce) {
    return std::make_shared<Transaction>(nonce, 1, 1000000000, TEST_TX_GAS_LIMIT, dev::bytes{},
                                         nodes[0]->getSecretKey(), destination, configs[0].genesis.chain_id);
  };
  const trx_hash_t first_extra("1111111111111111111111111111111111111111111111111111111111111111");
  const trx_hash_t second_extra("2222222222222222222222222222222222222222222222222222222222222222");
  const auto first = signed_transaction(1);
  const auto next = signed_transaction(2);
  ASSERT_EQ((*query)->consensus_query_live_transaction_status().queue_size, 0);

  const auto check = [&](const char* label, uint64_t source_id, const dev::bytes& encoded, uint8_t expected_status,
                         const std::vector<trx_hash_t>& expected_hashes, size_t expected_queue_size) {
    std::vector<network::ConsensusTransportEffect> effects;
    const network::ConsensusTransportExecutor executor{[&](const network::ConsensusTransportEffect& effect) {
      effects.push_back(effect);
      return network::ConsensusTransportExecutionResult{};
    }};
    std::cout << "RETAINED_PROBE " << label << " source_id=" << source_id << " rlp=" << dev::toHex(encoded) << '\n';
    auto& network_api = networkApi(*receiver);
    auto packet = network_api.retainIngressPacket(lane, network::kTransactionPacket, sender->getNodeId().asArray(),
                                                  session_id, encoded);
    ASSERT_TRUE(packet);
    packet->setSourceId(source_id);
    const auto outcome = network_api.ingestTransactionPacket(*packet, [] { return true; }, executor);
    ASSERT_TRUE(outcome);
    const auto& report = *outcome;
    const auto queue_size = (*query)->consensus_query_live_transaction_status().queue_size;
    std::cout << "RETAINED_REPORT " << label << " status=" << static_cast<unsigned>(report.status)
              << " admitted=" << report.admitted_transaction_count << " queued_effects=" << report.queued_effect_count
              << " queue_size=" << queue_size << " error=" << report.error_code << '\n';
    for (const auto& effect : effects) {
      std::cout << "RETAINED_EFFECT " << label << " id=" << effect.effect_id
                << " source_id=" << effect.source_payload_id << " lane=" << effect.transport_lane
                << " kind=" << static_cast<unsigned>(effect.kind)
                << " object_kind=" << static_cast<unsigned>(effect.object_kind)
                << " object_hash=" << dev::toHex(effect.object_hash) << '\n';
    }
    EXPECT_EQ(report.status, expected_status);
    EXPECT_EQ(report.admitted_transaction_count, expected_hashes.empty() ? 0 : 1);
    EXPECT_EQ(report.queued_effect_count, expected_hashes.size());
    EXPECT_EQ(queue_size, expected_queue_size);
    EXPECT_EQ(report.error_code, expected_status == 24 ? "NETWORK_TRANSACTION_PACKET_MALFORMED" : "");
    ASSERT_EQ(effects.size(), expected_hashes.size());
    for (size_t index = 0; index < effects.size(); ++index) {
      const auto& effect = effects[index];
      EXPECT_GT(effect.effect_id, 0);
      if (index != 0) {
        EXPECT_LT(effects[index - 1].effect_id, effect.effect_id);
      }
      EXPECT_EQ(effect.kind, 2);
      EXPECT_EQ(effect.object_kind, 2);
      EXPECT_EQ(effect.source_payload_id, source_id);
      EXPECT_EQ(effect.peer_id, sender->getNodeId().asArray());
      EXPECT_EQ(effect.object_hash, expected_hashes[index].asArray());
    }
  };
  check("valid", 10001, util::rlp_enc(network::tarcap::TransactionPacket{{first}, {first_extra, second_extra}}), 0,
        {first->getHash(), first_extra, second_extra}, 1);
  check("malformed", 10002, {0xc0}, 24, {}, 1);
  check("next_valid", 10003, util::rlp_enc(network::tarcap::TransactionPacket{{next}, {first_extra, second_extra}}), 0,
        {next->getHash(), first_extra, second_extra}, 2);
}

TEST_F(NetworkTest, rust_mode_transaction_pressure_preserves_control_capacity) {
  auto config = make_app_node_cfgs(1, 0, 20).front();
  auto node = create_node(config, false /*start*/);
  network::ConsensusNetworkApi network_api(node->getConsensusApplication());
  std::vector<std::unique_ptr<network::RetainedIngressPacket>> transactions;
  const dev::bytes payload{0xc0};
  constexpr std::array<uint8_t, 64> peer_id{};
  for (size_t attempt = 0; attempt < 128; ++attempt) {
    auto packet = network_api.retainIngressPacket(6, network::kTransactionPacket, peer_id, 1, payload);
    ASSERT_TRUE(packet);
    transactions.push_back(std::move(packet));
  }
  EXPECT_FALSE(network_api.retainIngressPacket(6, network::kTransactionPacket, peer_id, 1, payload));
  EXPECT_TRUE(network_api.retainIngressPacket(6, network::kStatusPacket, peer_id, 1, payload));
  EXPECT_TRUE(network_api.retainIngressPacket(6, network::kGetNextVotesSyncPacket, peer_id, 1, payload));
  EXPECT_TRUE(network_api.retainIngressPacket(6, network::kGetPillarVotesBundlePacket, peer_id, 1, payload));
  bool malformed = false;
  EXPECT_FALSE(network_api.retainIngressPacket(6, network::kGetNextVotesSyncPacket, peer_id, 1,
                                               dev::bytes(1024 * 1024 + 1), &malformed));
  EXPECT_TRUE(malformed);
  transactions.clear();
  EXPECT_TRUE(network_api.retainIngressPacket(6, network::kTransactionPacket, peer_id, 1, payload));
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

#ifdef RUSTAXA_ENABLE
TEST_F(NetworkTest, consensus_effect_execution_is_source_scoped_and_exactly_acknowledged) {
  auto conf = make_node_cfgs(1, 1, 5, /*enable_rpc_http=*/true).front();
  conf.db_path = data_dir / "consensus_network_api";
  auto consensus_service = openSeededApplication(conf);
  auto network_api = std::make_shared<network::ConsensusNetworkApi>(consensus_service);

  std::array<uint8_t, 64> peer_id{};
  peer_id.fill(0x71);
  const std::vector<uint8_t> invalid_request_rlp{0xC3, 0x82, 0x03, 0xE8};  // [1000]
  std::vector<std::string> executed;
  std::vector<uint8_t> report_reasons;
  const auto outcome = probePbftSyncRequest(*network_api, 6, peer_id, invalid_request_rlp, 73,
                                            network::PbftSyncRequestExecutor{
                                                .send_packet =
                                                    [&executed](uint32_t, const std::vector<uint8_t>&) {
                                                      executed.emplace_back("send");
                                                      return true;
                                                    },
                                                .clear_peer_syncing = [&executed] { executed.emplace_back("clear"); },
                                                .report_peer =
                                                    [&executed, &report_reasons](uint8_t reason) {
                                                      executed.emplace_back("report");
                                                      report_reasons.push_back(reason);
                                                    },
                                                .disconnect_peer = [&executed] { executed.emplace_back("disconnect"); },
                                            });

  EXPECT_EQ(outcome.status, 13);
  EXPECT_EQ(outcome.error_code, "NETWORK_PBFT_SYNC_HEIGHT_AHEAD");
  EXPECT_EQ(outcome.queued_effect_count, 2);
  EXPECT_EQ(executed, (std::vector<std::string>{"report", "disconnect"}));
  EXPECT_EQ(report_reasons, (std::vector<uint8_t>{3}));
  // The facade owns the root required by direct ingress even after the caller releases its copy.
  consensus_service.reset();

  std::array<uint8_t, 64> ingress_peer_id{};
  ingress_peer_id.fill(0x5a);
  const auto sync = network_api->beginPbftSync({
      .start = true,
      .now_ms = 100,
      .candidates =
          {{.peer_id = ingress_peer_id, .pbft_chain_size = 8, .peer_dag_synced = true, .dag_sync_allowed = true}},
  });
  ASSERT_TRUE(sync.started) << sync.error_code;
  const auto malformed_sync_payload =
      network_api->retainIngressPacket(6, network::kPbftSyncPacket, ingress_peer_id, 0, dev::bytes{0xc1, 0x80});
  ASSERT_TRUE(malformed_sync_payload);
  malformed_sync_payload->setSourceId(74);
  const auto malformed_sync_packet =
      network_api
          ->admitPbftSyncPacket(
              *malformed_sync_payload, 74, ingress_peer_id, {},
              network::PbftSyncIngressExecutor{[](const network::PbftSyncSlashingTransaction&) { return false; }},
              sync.generation, [] { return true; })
          .value();
  EXPECT_EQ(malformed_sync_packet.action, network::PbftSyncIngressAction::kMalicious);
  EXPECT_EQ(malformed_sync_packet.error_code, "NETWORK_PBFT_SYNC_PACKET_MALFORMED");

  const network::ConsensusTransportExecutor no_transport{
      .execute =
          [](const network::ConsensusTransportEffect&) {
            ADD_FAILURE() << "Malformed canonical packet unexpectedly queued a transport effect";
            return network::ConsensusTransportExecutionResult{};
          },
  };
  const network::ConsensusTransportExecutor successful_transport{
      .execute = [](const network::ConsensusTransportEffect&) { return network::ConsensusTransportExecutionResult{}; },
  };

  const auto pbft_vote = genDummyVote(PbftVoteTypes::soft_vote, 1, 1, 2, blk_hash_t{0x31});
  const auto pillar_vote = std::make_shared<PillarVote>(secret_t::random(), PbftPeriod{1}, blk_hash_t{0x32});
  const auto cpp_packet_bytes = [](const auto& packet) {
    const auto bytes = network::tarcap::encodePacketRlp(packet);
    return std::vector<uint8_t>(bytes.begin(), bytes.end());
  };
  const auto expect_normal_native_classification = [](const network::ConsensusPacketOutcome& outcome) {
    EXPECT_FALSE(outcome.malicious);
    EXPECT_EQ(outcome.error_code.find("MALFORMED"), std::string::npos) << outcome.error_code;
  };

  const network::VotePacketFacts vote_facts{
      .current_period = 1,
      .current_round = 1,
      .current_step = 2,
      .max_future_period_delta = 10,
      .max_future_round_delta = 10,
      .max_future_step_delta = 10,
  };
  const auto probe_vote = [&](network::SubprotocolPacketType type, uint64_t source_id, const dev::bytes& bytes,
                              const network::VotePacketFacts& facts,
                              const network::ConsensusTransportExecutor& executor) {
    auto packet = network_api->retainIngressPacket(6, type, ingress_peer_id, 0, bytes);
    if (!packet) {
      throw std::runtime_error("Unable to retain the vote test packet");
    }
    packet->setSourceId(source_id);
    return network_api->ingestVotePacket(*packet, type, facts, conf, [] { return true; }, executor).value();
  };
  expect_normal_native_classification(probe_vote(network::kVotePacket, 81,
                                                 cpp_packet_bytes(network::tarcap::VotePacket{pbft_vote, std::nullopt}),
                                                 vote_facts, successful_transport));
  expect_normal_native_classification(
      probe_vote(network::kVotesBundlePacket, 82,
                 cpp_packet_bytes(network::tarcap::VotesBundlePacket{OptimizedPbftVotesBundle{{pbft_vote}}}),
                 vote_facts, successful_transport));
  expect_normal_native_classification(probe_vote(network::kPillarVotePacket, 83,
                                                 cpp_packet_bytes(network::tarcap::PillarVotePacket{pillar_vote}),
                                                 vote_facts, successful_transport));
  expect_normal_native_classification(
      probe_vote(network::kPillarVotesBundlePacket, 84,
                 cpp_packet_bytes(network::tarcap::PillarVotesBundlePacket{OptimizedPillarVotesBundle{{pillar_vote}}}),
                 vote_facts, successful_transport));

  const dev::bytes malformed_vote_packet{0xc1, 0x80};
  const auto malformed_vote = probe_vote(network::kVotePacket, 77, malformed_vote_packet, {}, no_transport);
  EXPECT_TRUE(malformed_vote.malicious);
  EXPECT_EQ(malformed_vote.error_code, "NETWORK_PBFT_VOTE_PACKET_MALFORMED");
  const auto malformed_vote_bundle =
      probe_vote(network::kVotesBundlePacket, 78, malformed_vote_packet, {}, no_transport);
  EXPECT_TRUE(malformed_vote_bundle.malicious);
  EXPECT_EQ(malformed_vote_bundle.error_code, "NETWORK_PBFT_VOTES_BUNDLE_PACKET_MALFORMED");
  const auto malformed_pillar_vote =
      probe_vote(network::kPillarVotePacket, 79, malformed_vote_packet, {}, no_transport);
  EXPECT_TRUE(malformed_pillar_vote.malicious);
  EXPECT_EQ(malformed_pillar_vote.error_code, "PILLAR_VOTE_INGRESS_MALFORMED_RLP");
  const auto malformed_pillar_vote_bundle =
      probe_vote(network::kPillarVotesBundlePacket, 80, malformed_vote_packet, {}, no_transport);
  EXPECT_TRUE(malformed_pillar_vote_bundle.malicious);
  EXPECT_EQ(malformed_pillar_vote_bundle.error_code, "NETWORK_PILLAR_VOTES_BUNDLE_PACKET_MALFORMED");

  std::promise<void> first_executor_entered;
  std::promise<void> release_first_executor;
  std::promise<void> second_executor_entered;
  auto release_first = release_first_executor.get_future().share();
  auto first = std::async(std::launch::async, [&] {
    return probePbftSyncRequest(*network_api, 6, peer_id, invalid_request_rlp, 75,
                                network::PbftSyncRequestExecutor{
                                    .send_packet = {},
                                    .clear_peer_syncing = {},
                                    .report_peer =
                                        [&](uint8_t) {
                                          first_executor_entered.set_value();
                                          release_first.wait();
                                        },
                                    .disconnect_peer = [] {},
                                });
  });
  first_executor_entered.get_future().wait();
  auto second = std::async(std::launch::async, [&] {
    return probePbftSyncRequest(*network_api, 6, peer_id, invalid_request_rlp, 76,
                                network::PbftSyncRequestExecutor{
                                    .send_packet = {},
                                    .clear_peer_syncing = {},
                                    .report_peer = [&](uint8_t) { second_executor_entered.set_value(); },
                                    .disconnect_peer = [] {},
                                });
  });
  auto second_entered = second_executor_entered.get_future();
  EXPECT_EQ(second_entered.wait_for(100ms), std::future_status::timeout);
  release_first_executor.set_value();
  EXPECT_EQ(second_entered.wait_for(5s), std::future_status::ready);
  EXPECT_EQ(first.get().queued_effect_count, 2);
  EXPECT_EQ(second.get().queued_effect_count, 2);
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
