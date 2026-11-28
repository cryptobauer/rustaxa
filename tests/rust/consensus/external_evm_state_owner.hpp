#pragma once

#ifdef RUSTAXA_ENABLE

#include <memory>
#include <mutex>
#include <optional>
#include <vector>

#include "config/config.hpp"
#include "final_chain/data.hpp"
#include "final_chain/state_api.hpp"
#include "rustaxa-bridge/historical_fixture.rs.h"

namespace taraxa {

class ConsensusApplication;

/** Reports the exact StateAPI results and the epoch that staged these transactions. */
struct HistoricalExecution {
  uint64_t state_api_epoch;
  std::vector<state_api::ExecutionResult> results;
};

/** Echoes the request identity and hash order when estimating gas for the fixture. */
struct HistoricalGasBatch {
  rustaxa::HostEffectId effect_id{};
  uint64_t proposal_period = 0;
  std::vector<trx_hash_t> hashes;
  std::vector<bytes> transactions;
  bool succeeded = false;
  uint64_t observed_block = 0;
  std::vector<uint64_t> gas_used;
  std::vector<bytes> result_rlps;
  std::string error_code;
};

/**
 * Owns the concrete EVM database used by the historical StateAPI fixture.
 *
 * The owner serializes every StateAPI operation with one mutex, rejects reads
 * while a concrete execution is staged, and exposes only operation-shaped
 * requests. Native consensus remains authoritative for planning, publication,
 * retries, and finalized indexes. The owner must be bound to exactly one
 * ConsensusApplication before any query-dependent operation is invoked.
 */
class ExternalEvmStateOwner final {
 public:
  explicit ExternalEvmStateOwner(const FullNodeConfig& config);
  ~ExternalEvmStateOwner();

  ExternalEvmStateOwner(const ExternalEvmStateOwner&) = delete;
  ExternalEvmStateOwner(ExternalEvmStateOwner&&) = delete;
  ExternalEvmStateOwner& operator=(const ExternalEvmStateOwner&) = delete;
  ExternalEvmStateOwner& operator=(ExternalEvmStateOwner&&) = delete;

  /** Binds the native root used for canonical headers, native calls, and index pruning. */
  void bindApplication(const std::shared_ptr<ConsensusApplication>& application);
  /** Returns the concrete descriptor needed to restore the native application root. */
  state_api::StateDescriptor lastCommittedStateDescriptor() const;

  rustaxa::HostFinalChainPreflightReport loadCommittedState(const rustaxa::HostFinalChainPreflightRequest& request);
  /** Stages the exact marker and transactions. A stale epoch or pending transition rejects the request. */
  HistoricalExecution executeTransactions(uint64_t epoch, const bytes& marker, const state_api::EVMBlock& block,
                                           const std::vector<state_api::EVMTransaction>& transactions);
  rustaxa::HostFinalChainPreflightReport discardState(rust::Slice<const uint8_t> concrete_marker_rlp,
                                                      uint64_t expected_state_api_epoch);
  HistoricalGasBatch estimateDagTransactionGas(const HistoricalGasBatch& request) const;

  std::optional<state_api::Account> account(const addr_t& address,
                                            std::optional<EthBlockNumber> block_number = {}) const;
  state_api::ExecutionResult call(const state_api::EVMTransaction& transaction,
                                  std::optional<EthBlockNumber> block_number = {}) const;
  /** Prunes concrete state and native finalized indexes at one operation boundary. */
  void prune(EthBlockNumber block_number);

 private:
  std::shared_ptr<ConsensusApplication> application() const;
  std::shared_ptr<const final_chain::BlockHeader> blockHeader(EthBlockNumber block_number) const;
  EthBlockNumber lastBlockNumber() const;
  h256 blockHash(EthBlockNumber block_number) const;
  void ensureReadableLocked() const;

  mutable std::mutex mutex_;
  mutable std::mutex application_mutex_;
  std::weak_ptr<ConsensusApplication> application_;
  StateAPI state_api_;
  /** Opaque process-local identity of the current StateAPI transition instance. */
  uint64_t state_api_epoch_;
  /** False after an ambiguous discard error until process-level reconstruction. */
  bool state_api_epoch_valid_{true};
};

}  // namespace taraxa

#endif  // RUSTAXA_ENABLE
