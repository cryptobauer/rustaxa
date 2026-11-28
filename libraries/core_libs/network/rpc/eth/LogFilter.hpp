#pragma once

#include <algorithm>
#include <functional>

#include "data.hpp"
#include "final_chain/final_chain.hpp"

namespace taraxa::net::rpc::eth {

struct LogReplayReader;

struct LogFilter {
  using Topics = std::array<std::unordered_set<h256>, 4>;

 private:
  EthBlockNumber from_block_;
  std::optional<EthBlockNumber> to_block_;
  AddressSet addresses_;
  Topics topics_;
  bool is_range_only_ = false;

 public:
  LogFilter(EthBlockNumber from_block, std::optional<EthBlockNumber> to_block, AddressSet addresses,
            LogFilter::Topics topics);
  std::vector<LogBloom> bloomPossibilities() const;
  bool matches(LogBloom b) const;
  void match_one(const TransactionReceipt& r, const std::function<void(size_t)>& cb) const;
  bool blk_number_matches(EthBlockNumber blk_n) const;
  void match_one(const ExtendedTransactionLocation& trx_loc, const TransactionReceipt& r,
                 const std::function<void(const LocalisedLogEntry&)>& cb) const;
  std::vector<LocalisedLogEntry> match_all(
      EthBlockNumber last_block_number,
      const std::function<std::vector<EthBlockNumber>(const LogBloom&, EthBlockNumber, EthBlockNumber)>&
          blocks_with_bloom,
      const std::function<std::vector<std::pair<ExtendedTransactionLocation, TransactionReceipt>>(EthBlockNumber)>&
          block_receipts) const;
  std::vector<LocalisedLogEntry> match_all(const LogReplayReader& reader) const;
#ifndef RUSTAXA_ENABLE
  std::vector<LocalisedLogEntry> match_all(const final_chain::FinalChain& final_chain) const;
#endif
};

// LogReplayReader is the minimal finalized-log replay boundary used by ETH log
// filters. It supplies finalized head, bloom-index candidates, and receipt rows;
// LogFilter still owns JSON filter semantics and per-log matching.
struct LogReplayReader {
  std::function<EthBlockNumber()> latest_finalized_block_number;
  std::function<std::vector<EthBlockNumber>(const LogBloom&, EthBlockNumber, EthBlockNumber)> blocks_with_bloom;
  std::function<std::vector<std::pair<ExtendedTransactionLocation, TransactionReceipt>>(EthBlockNumber)>
      block_receipts_by_number;
};

/** Finalized block identity, bloom, and receipts for live log filtering. */
struct LiveLogBlock {
  EthBlockNumber block_number = 0;
  blk_hash_t block_hash;
  LogBloom log_bloom;
  TransactionHashes transaction_hashes;
  TransactionReceipts transaction_receipts;
};

/** Matches a filter against finalized logs. An empty callback disables matching. */
struct LiveLogSubscriptionApi {
  std::function<std::vector<LocalisedLogEntry>(const LogFilter&, const LiveLogBlock&)> matching_logs;
};

/** Returns the default matcher for receipts with corresponding transaction hashes. */
inline LiveLogSubscriptionApi makeLiveLogSubscriptionApi() {
  LiveLogSubscriptionApi api;
  api.matching_logs = [](const LogFilter& filter, const LiveLogBlock& block) {
    std::vector<LocalisedLogEntry> logs;
    if (!filter.matches(block.log_bloom)) {
      return logs;
    }

    const auto receipt_count = std::min(block.transaction_receipts.size(), block.transaction_hashes.size());
    for (uint32_t idx = 0; idx < receipt_count; ++idx) {
      ExtendedTransactionLocation loc{{{block.block_number, idx}, block.block_hash}, block.transaction_hashes[idx]};
      filter.match_one(loc, block.transaction_receipts[idx],
                       [&](const LocalisedLogEntry& entry) { logs.push_back(entry); });
    }
    return logs;
  };
  return api;
}

AddressSet parse_addresses(const Json::Value& json);
LogFilter::Topics parse_topics(const Json::Value& json);

}  // namespace taraxa::net::rpc::eth
