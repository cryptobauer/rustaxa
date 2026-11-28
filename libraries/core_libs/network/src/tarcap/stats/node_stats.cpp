#include "network/tarcap/stats/node_stats.hpp"

#include "config/version.hpp"
#ifndef RUSTAXA_ENABLE
#include "dag/dag_manager.hpp"
#endif
#include "libp2p/Common.h"
#ifdef RUSTAXA_ENABLE
#include "network/consensus_query.hpp"
#endif
#ifndef RUSTAXA_ENABLE
#include "network/tarcap/shared_states/pbft_syncing_state.hpp"
#endif
#include "network/tarcap/stats/time_period_packets_stats.hpp"
#include "network/tarcap/taraxa_peer.hpp"
#include "network/threadpool/tarcap_thread_pool.hpp"
#include "vote/vrf_sortition.hpp"
#ifndef RUSTAXA_ENABLE
#include "pbft/pbft_manager.hpp"
#endif
#ifndef RUSTAXA_ENABLE
#include "transaction/transaction_manager.hpp"
#include "vote_manager/vote_manager.hpp"
#endif

namespace taraxa::network::tarcap {

NodeStats::NodeStats(
#ifndef RUSTAXA_ENABLE
    std::shared_ptr<PbftSyncingState> pbft_syncing_state,
#endif
    net::ConsensusQueryClient pbft_chain,
#ifdef RUSTAXA_ENABLE
                     network::ConsensusLiveStatusProvider consensus_status,
                     network::ConsensusVoteStatusProvider consensus_vote_status,
#else
                     std::shared_ptr<PbftManager> pbft_mgr, std::shared_ptr<VoteManager> vote_mgr,
                     std::shared_ptr<DagManager> dag_mgr, std::shared_ptr<TransactionManager> trx_mgr,
#endif
                     std::shared_ptr<TimePeriodPacketsStats> packets_stats,
                     std::shared_ptr<const threadpool::PacketsThreadPool> thread_pool, const FullNodeConfig &config)
    :
#ifndef RUSTAXA_ENABLE
      pbft_syncing_state_(std::move(pbft_syncing_state)),
#endif
      pbft_chain_(std::move(pbft_chain)),
#ifdef RUSTAXA_ENABLE
      consensus_status_(std::move(consensus_status)),
      consensus_vote_status_(std::move(consensus_vote_status)),
#else
      pbft_mgr_(std::move(pbft_mgr)),
      dag_mgr_(std::move(dag_mgr)),
      vote_mgr_(std::move(vote_mgr)),
      trx_mgr_(std::move(trx_mgr)),
#endif
      packets_stats_(std::move(packets_stats)),
      thread_pool_(std::move(thread_pool)),
      node_addresses_("") {
  const auto &node_addr = config.getFirstWallet().node_addr;
  LOG_OBJECTS_CREATE("SUMMARY");

  std::for_each(config.wallets.begin(), config.wallets.end(),
                [&](const WalletConfig &wallet) { node_addresses_ += wallet.node_addr.toString() + " "; });
}

uint64_t NodeStats::syncTimeSeconds() const { return syncing_duration_seconds; }

void NodeStats::logNodeStats(const std::vector<std::shared_ptr<network::tarcap::TaraxaPeer>> &all_peers,
                             const std::vector<std::string> &nodes) {
#ifdef RUSTAXA_ENABLE
  const auto now_ms = std::chrono::duration_cast<std::chrono::milliseconds>(
                          std::chrono::steady_clock::now().time_since_epoch())
                          .count();
  const auto native_sync_status = (*pbft_chain_)->consensus_query_pbft_sync_status(now_ms);
  const bool is_pbft_syncing = native_sync_status.active;
#else
  const bool is_pbft_syncing = pbft_syncing_state_->isPbftSyncing();
#endif

  dev::p2p::NodeID max_pbft_round_node_id;
  dev::p2p::NodeID max_pbft_chain_node_id;
  dev::p2p::NodeID max_node_dag_level_node_id;
  uint64_t peer_max_pbft_round = 1;
  uint64_t peer_max_pbft_chain_size = 1;
  uint64_t peer_max_node_dag_level = 1;

  const size_t peers_size = all_peers.size();
  std::string connected_peers_str{""};
  std::string connected_peers_str_with_ip{""};

  size_t number_of_discov_peers = nodes.size();
  for (auto const &peer : all_peers) {
    // Find max pbft chain size
    if (peer->pbft_chain_size_ > peer_max_pbft_chain_size) {
      peer_max_pbft_chain_size = peer->pbft_chain_size_;
      max_pbft_chain_node_id = peer->getId();
    }

    // Find max dag level
    if (peer->dag_level_ > peer_max_node_dag_level) {
      peer_max_node_dag_level = peer->dag_level_;
      max_node_dag_level_node_id = peer->getId();
    }

    // Find max peer PBFT round
    if (peer->pbft_round_ > peer_max_pbft_round) {
      peer_max_pbft_round = peer->pbft_round_;
      max_pbft_round_node_id = peer->getId();
    }

    connected_peers_str += peer->getId().abridged() + " ";
    connected_peers_str_with_ip += peer->getId().abridged() + ":" + peer->address_ + " ";
  }

  // Local dag info...
#ifdef RUSTAXA_ENABLE
  const auto live_dag_status = (*pbft_chain_)->consensus_query_live_dag_status();
  const auto live_transaction_status = (*pbft_chain_)->consensus_query_live_transaction_status();
  const auto local_max_level_in_dag = live_dag_status.max_level;
#else
  const auto local_max_level_in_dag = dag_mgr_->getMaxLevel();
#endif

  // Local pbft info...
#ifdef RUSTAXA_ENABLE
  const auto live_status = consensus_status_();
  const auto local_pbft_round = live_status.round;
  const auto local_pbft_period = live_status.period;
  const auto progress = net::consensusPbftProgress(pbft_chain_);
  const auto local_chain_size = progress.finalized_period;
  const auto local_chain_size_without_empty_blocks = progress.non_empty_finalized_periods;
#else
  const auto [local_pbft_round, local_pbft_period] = pbft_mgr_->getPbftRoundAndPeriod();
  const auto local_chain_size = pbft_chain_->getPbftChainSize();
  const auto local_chain_size_without_empty_blocks = pbft_chain_->getPbftChainSizeExcludingEmptyPbftBlocks();
#endif

#ifdef RUSTAXA_ENABLE
  const auto vote_status = consensus_vote_status_();
#endif
  const auto local_dpos_total_votes_count =
#ifdef RUSTAXA_ENABLE
      vote_status.total_dpos_votes;
#else
      pbft_mgr_->getCurrentDposTotalVotesCount();
#endif
  uint64_t local_dpos_node_votes_count = 0;
#ifdef RUSTAXA_ENABLE
  if (const auto votes_count = vote_status.node_dpos_votes) {
#else
  if (const auto votes_count = pbft_mgr_->getCurrentNodeVotesCount()) {
#endif
    local_dpos_node_votes_count = *votes_count;
  }
#ifdef RUSTAXA_ENABLE
  const auto threshold =
      (*pbft_chain_)
          ->consensus_query_pbft_vote_threshold(local_pbft_period - 1, static_cast<uint8_t>(PbftVoteTypes::cert_vote));
  const auto local_twotplusone = threshold.has_threshold ? std::optional<uint64_t>{threshold.threshold} : std::nullopt;
#else
  const auto local_twotplusone = vote_mgr_->getPbftTwoTPlusOne(local_pbft_period - 1, PbftVoteTypes::cert_vote);
#endif

  // Syncing period...
  const auto local_pbft_sync_period =
#ifdef RUSTAXA_ENABLE
      live_status.syncing_period;
#else
      pbft_mgr_->pbftSyncingPeriod();
#endif

  // Decide if making progress...
  const auto pbft_consensus_rounds_advanced =
      (local_pbft_round > local_pbft_round_prev_interval_) ? (local_pbft_round - local_pbft_round_prev_interval_) : 0;
  const auto pbft_chain_size_growth = local_chain_size - local_chain_size_prev_interval_;
  const auto pbft_sync_period_progress = local_pbft_sync_period - local_pbft_sync_period_prev_interval_;
  const auto dag_level_growh = local_max_level_in_dag - local_max_level_in_dag_prev_interval_;

  const bool making_pbft_consensus_progress = (pbft_consensus_rounds_advanced > 0);
  const bool making_pbft_chain_progress = (pbft_chain_size_growth > 0);
  const bool making_pbft_sync_period_progress = (pbft_sync_period_progress > 0);
  const bool making_dag_progress = (dag_level_growh > 0);

  // Update syncing interval counts
  static auto previous_call_time = std::chrono::steady_clock::now();
  auto current_call_time = std::chrono::steady_clock::now();
  uint64_t delta = std::chrono::duration_cast<std::chrono::seconds>(current_call_time - previous_call_time).count();

  if (is_pbft_syncing) {
    intervals_syncing_since_launch_++;

    syncing_duration_seconds += delta;
    stalled_syncing_duration_seconds =
        (!making_pbft_chain_progress && !making_dag_progress) ? stalled_syncing_duration_seconds + delta : 0;
  } else {
    intervals_in_sync_since_launch_++;

    syncing_duration_seconds = 0;
    stalled_syncing_duration_seconds = 0;
  }
  previous_call_time = current_call_time;

  LOG(log_dg_) << "Making PBFT chain progress: " << std::boolalpha << making_pbft_chain_progress << " (advanced "
               << pbft_chain_size_growth << " blocks)";
  if (is_pbft_syncing) {
    LOG(log_dg_) << "Making PBFT sync period progress: " << std::boolalpha << making_pbft_sync_period_progress
                 << " (synced " << pbft_sync_period_progress << " blocks)";
  }
  LOG(log_dg_) << "Making PBFT consensus progress: " << std::boolalpha << making_pbft_consensus_progress
               << " (advanced " << pbft_consensus_rounds_advanced << " rounds)";
  LOG(log_dg_) << "Making DAG progress: " << std::boolalpha << making_dag_progress << " (grew " << dag_level_growh
               << " dag levels)";

  LOG(log_nf_) << "Build version: " << TARAXA_COMMIT_HASH;
  LOG(log_nf_) << "Node addresses: [" << node_addresses_ << "]";
  LOG(log_nf_) << "Connected to " << peers_size << " peers: [ " << connected_peers_str << "]";
  LOG(log_dg_) << "Connected peers: [ " << connected_peers_str_with_ip << "]";
  LOG(log_nf_) << "Number of discovered peers: " << number_of_discov_peers;
  LOG(log_dg_) << "Discovered peers: " << nodes;

  if (is_pbft_syncing) {
    // Syncing...
    const auto percent_synced = (local_pbft_sync_period * 100) / peer_max_pbft_chain_size;
    const auto syncing_time_sec =
#ifdef RUSTAXA_ENABLE
        native_sync_status.elapsed_ms / 1000;
#else
        syncTimeSeconds();
#endif
#ifdef RUSTAXA_ENABLE
    std::shared_ptr<TaraxaPeer> syncing_peer;
    if (native_sync_status.has_peer) {
      const dev::p2p::NodeID syncing_peer_id(native_sync_status.peer_id.data(),
                                             dev::p2p::NodeID::ConstructFromPointer);
      const auto match = std::find_if(all_peers.begin(), all_peers.end(), [&syncing_peer_id](const auto &candidate) {
        return candidate->getId() == syncing_peer_id;
      });
      if (match != all_peers.end()) {
        syncing_peer = *match;
      }
    }
#else
    const auto syncing_peer = pbft_syncing_state_->syncingPeer();
#endif

    LOG(log_nf_) << "Syncing for " << syncing_time_sec << " seconds, " << percent_synced << "% synced";
    LOG(log_nf_) << "Currently syncing from node " << (syncing_peer ? syncing_peer->getId().abridged() : "None");
    LOG(log_nf_) << "Max peer PBFT chain size:       " << peer_max_pbft_chain_size << " (peer "
                 << max_pbft_chain_node_id << ")";
    LOG(log_nf_) << "Max peer PBFT consensus round FOR SYNCING:  " << peer_max_pbft_round << " (peer "
                 << max_pbft_round_node_id << ")";
    LOG(log_nf_) << "Max peer DAG level:             " << peer_max_node_dag_level << " (peer "
                 << max_node_dag_level_node_id << ")";
  } else {
    const auto sync_percentage =
        (100 * intervals_in_sync_since_launch_) / (intervals_in_sync_since_launch_ + intervals_syncing_since_launch_);
    LOG(log_nf_) << "In sync since launch for " << sync_percentage << "% of the time";
  }
  LOG(log_nf_) << "Max DAG block level in DAG:      " << local_max_level_in_dag;
  LOG(log_nf_) << "PBFT chain size:                 " << local_chain_size << " ("
               << local_chain_size_without_empty_blocks << ")";
  LOG(log_nf_) << "Current PBFT period:             " << local_pbft_period;
  LOG(log_nf_) << "Current PBFT round:              " << local_pbft_round;
  LOG(log_nf_) << "DPOS total votes count:          "
               << (local_dpos_total_votes_count.has_value() ? std::to_string(*local_dpos_total_votes_count)
                                                            : "Info not available");
  LOG(log_nf_) << "PBFT consensus 2t+1 threshold:   "
               << (local_twotplusone.has_value() ? std::to_string(*local_twotplusone) : "Info not available");
  LOG(log_nf_) << "Node eligible vote count:        " << std::to_string(local_dpos_node_votes_count);

  LOG(log_dg_) << "****** Memory structures sizes ******";
#ifdef RUSTAXA_ENABLE
  LOG(log_dg_) << "Verified votes size:             " << (*pbft_chain_)->consensus_query_verified_vote_count();
#else
  LOG(log_dg_) << "Verified votes size:             " << vote_mgr_->getVerifiedVotesSize();
#endif
  LOG(log_dg_) << "Non finalized txs size:          " <<
#ifdef RUSTAXA_ENABLE
      live_transaction_status.non_finalized_size;
  LOG(log_dg_) << "Txs pool size:                   " << live_transaction_status.queue_size;
  const auto non_finalized_blocks_levels = live_dag_status.non_finalized_levels;
  const auto non_finalized_blocks_size = live_dag_status.non_finalized_blocks;
#else
      trx_mgr_->getNonfinalizedTrxSize();
  LOG(log_dg_) << "Txs pool size:                   " << trx_mgr_->getTransactionPoolSize();
  const auto [non_finalized_blocks_levels, non_finalized_blocks_size] = dag_mgr_->getNonFinalizedBlocksSize();
#endif
  LOG(log_dg_) << "Non finalized dag blocks levels: " << non_finalized_blocks_levels;
  LOG(log_dg_) << "Non finalized dag blocks size:   " << non_finalized_blocks_size;

  const auto [high_priority_queue_size, mid_priority_queue_size, low_priority_queue_size] =
      thread_pool_->getQueueSize();
  LOG(log_dg_) << "High priority queue size: " << high_priority_queue_size;
  LOG(log_dg_) << "Mid priority queue size: " << mid_priority_queue_size;
  LOG(log_dg_) << "Low priority queue size: " << low_priority_queue_size;

  LOG(log_nf_) << "------------- tl;dr -------------";

  if (making_pbft_chain_progress) {
    if (is_pbft_syncing) {
      LOG(log_nf_) << "STATUS: GOOD. ACTIVELY SYNCING";
    } else if (local_dpos_node_votes_count) {
      LOG(log_nf_) << "STATUS: GOOD. NODE SYNCED AND PARTICIPATING IN CONSENSUS";
    } else {
      LOG(log_nf_) << "STATUS: GOOD. NODE SYNCED";
    }
  } else if (is_pbft_syncing && (making_pbft_sync_period_progress || making_dag_progress)) {
    LOG(log_nf_) << "STATUS: PENDING SYNCED DATA";
  } else if (!is_pbft_syncing && making_pbft_consensus_progress) {
    if (local_dpos_node_votes_count) {
      LOG(log_nf_) << "STATUS: PARTICIPATING IN CONSENSUS BUT NO NEW FINALIZED BLOCKS";
    } else {
      LOG(log_nf_) << "STATUS: NODE SYNCED BUT NO NEW FINALIZED BLOCKS";
    }
  } else if (!is_pbft_syncing && making_dag_progress) {
    LOG(log_nf_) << "STATUS: PBFT STALLED, POSSIBLY PARTITIONED. NODE HAS NOT RESTARTED SYNCING";
  } else if (peers_size) {
    if (is_pbft_syncing) {
      LOG(log_nf_) << "STATUS: SYNCING STALLED. NO PROGRESS MADE IN LAST " << stalled_syncing_duration_seconds
                   << " SECONDS";
    } else {
      LOG(log_nf_) << "STATUS: STUCK. NODE HAS NOT RESTARTED SYNCING";
    }
  } else {
    // Peer size is zero...
    LOG(log_nf_) << "STATUS: NOT CONNECTED TO ANY PEERS. POSSIBLE CONFIG ISSUE OR NETWORK CONNECTIVITY";
  }

  LOG(log_nf_) << "In the last " << delta << " seconds...";

  if (is_pbft_syncing) {
    LOG(log_nf_) << "PBFT sync period progress:      " << pbft_sync_period_progress;
  }

  LOG(log_nf_) << "PBFT chain blocks added:        " << pbft_chain_size_growth;
  LOG(log_nf_) << "PBFT rounds advanced:           " << pbft_consensus_rounds_advanced;
  LOG(log_nf_) << "DAG level growth:               " << dag_level_growh;

  LOG(log_nf_) << "##################################";

  // Node stats info history
  local_max_level_in_dag_prev_interval_ = local_max_level_in_dag;
  local_pbft_round_prev_interval_ = local_pbft_round;
  local_chain_size_prev_interval_ = local_chain_size;
  local_pbft_sync_period_prev_interval_ = local_pbft_sync_period;
}

Json::Value NodeStats::getStatus(
    std::map<network::tarcap::TarcapVersion, std::shared_ptr<network::tarcap::TaraxaPeer>> peers) const {
  Json::Value res;
  dev::p2p::NodeID max_pbft_round_nodeID;
  dev::p2p::NodeID max_pbft_chain_nodeID;
  dev::p2p::NodeID max_node_dag_level_nodeID;
  uint64_t peer_max_pbft_round = 1;
  uint64_t peer_max_pbft_chain_size = 1;
  uint64_t peer_max_node_dag_level = 1;

  res["peers"] = Json::Value(Json::arrayValue);

  for (auto const &peer : peers) {
    Json::Value peer_status;
    peer_status["node_id"] = peer.second->getId().toString();
    peer_status["net_version"] = Json::UInt64(peer.first);
    peer_status["dag_level"] = Json::UInt64(peer.second->dag_level_);
    peer_status["pbft_size"] = Json::UInt64(peer.second->pbft_chain_size_);
    peer_status["dag_synced"] = !peer.second->syncing_;
    res["peers"].append(peer_status);
    // Find max pbft chain size
    if (peer.second->pbft_chain_size_ > peer_max_pbft_chain_size) {
      peer_max_pbft_chain_size = peer.second->pbft_chain_size_;
      max_pbft_chain_nodeID = peer.second->getId();
    }

    // Find max dag level
    if (peer.second->dag_level_ > peer_max_node_dag_level) {
      peer_max_node_dag_level = peer.second->dag_level_;
      max_node_dag_level_nodeID = peer.second->getId();
    }

    // Find max peer PBFT round
    if (peer.second->pbft_round_ > peer_max_pbft_round) {
      peer_max_pbft_round = peer.second->pbft_round_;
      max_pbft_round_nodeID = peer.second->getId();
    }
  }

#ifdef RUSTAXA_ENABLE
  const auto now_ms = std::chrono::duration_cast<std::chrono::milliseconds>(
                          std::chrono::steady_clock::now().time_since_epoch())
                          .count();
  const auto sync = (*pbft_chain_)->consensus_query_pbft_sync_status(now_ms);
  if (sync.active && sync.has_peer) {
    res["syncing_from_node_id"] =
        dev::p2p::NodeID(sync.peer_id.data(), dev::p2p::NodeID::ConstructFromPointer).toString();
  }
#else
#ifdef RUSTAXA_ENABLE
  const auto now_ms = std::chrono::duration_cast<std::chrono::milliseconds>(
                          std::chrono::steady_clock::now().time_since_epoch())
                          .count();
  const auto sync = (*pbft_chain_)->consensus_query_pbft_sync_status(now_ms);
  if (sync.active && sync.has_peer) {
    res["syncing_from_node_id"] =
        dev::p2p::NodeID(sync.peer_id.data(), dev::p2p::NodeID::ConstructFromPointer).toString();
  }
#else
  if (const auto syncing_peer = pbft_syncing_state_->syncingPeer();
      syncing_peer && pbft_syncing_state_->isPbftSyncing()) {
    res["syncing_from_node_id"] = syncing_peer->getId().toString();
  }
#endif
#endif

  res["peer_max_pbft_round"] = Json::UInt64(peer_max_pbft_round);
  res["peer_max_pbft_chain_size"] = Json::UInt64(peer_max_pbft_chain_size);
  res["peer_max_node_dag_level"] = Json::UInt64(peer_max_node_dag_level);
  res["peer_max_pbft_round_node_id"] = max_pbft_round_nodeID.toString();
  res["peer_max_pbft_chain_size_node_id"] = max_pbft_chain_nodeID.toString();
  res["peer_max_node_dag_level_node_id"] = max_node_dag_level_nodeID.toString();

  return res;
}

}  // namespace taraxa::network::tarcap
