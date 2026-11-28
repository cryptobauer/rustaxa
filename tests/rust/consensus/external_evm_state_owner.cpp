#include "external_evm_state_owner.hpp"

#ifdef RUSTAXA_ENABLE

#include <algorithm>
#include <array>
#include <atomic>
#include <cstring>
#include <iterator>
#include <limits>
#include <stdexcept>
#include <utility>

#include "common/encoding_rlp.hpp"
#include "rustaxa-bridge/historical_fixture.rs.h"
#include "consensus/consensus_application.hpp"
#include "storage/storage.hpp"
#include "transaction/receipt.hpp"
#include "transaction/transaction.hpp"

namespace taraxa {
namespace {

uint64_t nextStateApiEpoch() {
  static std::atomic<uint64_t> next_epoch{1};
  auto epoch = next_epoch.load(std::memory_order_relaxed);
  while (epoch) {
    const auto successor = epoch == std::numeric_limits<uint64_t>::max() ? 0 : epoch + 1;
    if (next_epoch.compare_exchange_weak(epoch, successor, std::memory_order_relaxed)) return epoch;
  }
  throw std::overflow_error("StateAPI runtime epoch exhausted");
}

std::array<uint8_t, 32> toArray(const h256& hash) {
  std::array<uint8_t, 32> bytes{};
  std::memcpy(bytes.data(), hash.data(), bytes.size());
  return bytes;
}

rust::Vec<uint8_t> toRustBytes(const bytes& value) {
  rust::Vec<uint8_t> result;
  result.reserve(value.size());
  std::copy(value.begin(), value.end(), std::back_inserter(result));
  return result;
}

}  // namespace

ExternalEvmStateOwner::ExternalEvmStateOwner(const FullNodeConfig& config)
    : state_api_([this](EthBlockNumber block_number) { return blockHash(block_number); }, config.genesis.state,
                 config.opts_final_chain, {(config.db_path / "state_db").string()}),
      state_api_epoch_(nextStateApiEpoch()) {}

ExternalEvmStateOwner::~ExternalEvmStateOwner() = default;

void ExternalEvmStateOwner::bindApplication(const std::shared_ptr<ConsensusApplication>& application) {
  if (!application) throw std::invalid_argument("ExternalEvmStateOwner requires ConsensusApplication");
  const std::scoped_lock lock(application_mutex_);
  if (!application_.expired()) throw std::logic_error("ExternalEvmStateOwner is already bound");
  application_ = application;
}

std::shared_ptr<ConsensusApplication> ExternalEvmStateOwner::application() const {
  const std::scoped_lock lock(application_mutex_);
  auto result = application_.lock();
  if (!result) throw std::logic_error("EXTERNAL_EVM_APPLICATION_UNAVAILABLE");
  return result;
}

void ExternalEvmStateOwner::ensureReadableLocked() const {
  if (!state_api_epoch_valid_) throw DbException("FINAL_CHAIN_STATE_API_LIFECYCLE_POISONED");
  if (state_api_.get_pending_concrete_execution()) throw DbException("FINAL_CHAIN_CONCRETE_STATE_STAGED");
}

state_api::StateDescriptor ExternalEvmStateOwner::lastCommittedStateDescriptor() const {
  const std::scoped_lock lock(mutex_);
  return state_api_.get_last_committed_state_descriptor();
}

rustaxa::HostFinalChainPreflightReport ExternalEvmStateOwner::loadCommittedState(
    const rustaxa::HostFinalChainPreflightRequest& request) {
  rustaxa::HostFinalChainPreflightReport report{};
  report.request_id = request.request_id;
  try {
    const std::scoped_lock lock(mutex_);
    if (!state_api_epoch_valid_) throw DbException("FINAL_CHAIN_STATE_API_LIFECYCLE_POISONED");
    report.state_api_epoch = state_api_epoch_;
    report.concrete_provenance_rlp = toRustBytes(state_api_.activate_concrete_root_policy(
        h256(request.concrete_chain_identity.data(), h256::ConstructFromPointer)));
    if (const auto pending = state_api_.get_pending_concrete_execution()) {
      report.pending_concrete_marker_rlp = toRustBytes(*pending);
    }
    const auto descriptor = state_api_.get_last_committed_state_descriptor();
    report.committed_period = descriptor.blk_num;
    report.committed_state_root = toArray(descriptor.state_root);
    report.succeeded = true;
  } catch (const std::exception& error) {
    report.error_code = rust::String(std::string("FINAL_CHAIN_STATE_DB_PREFLIGHT_FAILED: ") + error.what());
  }
  return report;
}

HistoricalExecution ExternalEvmStateOwner::executeTransactions(
    uint64_t epoch, const bytes& marker, const state_api::EVMBlock& block,
    const std::vector<state_api::EVMTransaction>& transactions) {
  const std::scoped_lock lock(mutex_);
  if (!epoch || epoch != state_api_epoch_) throw DbException("FINAL_CHAIN_STATE_API_EPOCH_MISMATCH");
  ensureReadableLocked();
  state_api_.stage_concrete_execution(marker);
  const auto& results = state_api_.execute_transactions(block, transactions).execution_results;
  if (results.size() != transactions.size()) throw DbException("FINAL_CHAIN_EXECUTION_RESULT_COUNT_MISMATCH");
  return {state_api_epoch_, results};
}

rustaxa::HostFinalChainPreflightReport ExternalEvmStateOwner::discardState(
    rust::Slice<const uint8_t> concrete_marker_rlp, uint64_t expected_state_api_epoch) {
  rustaxa::HostFinalChainPreflightReport report{};
  const std::scoped_lock lock(mutex_);
  try {
    if (!state_api_epoch_valid_) throw DbException("FINAL_CHAIN_STATE_API_LIFECYCLE_POISONED");
    if (!expected_state_api_epoch || expected_state_api_epoch != state_api_epoch_) {
      throw DbException("FINAL_CHAIN_STATE_API_EPOCH_MISMATCH");
    }
    // From this point any exception is ambiguous: Go may already have closed
    // and reconstructed its StateTransition. Keep the owner poisoned until
    // every descriptor/provenance/pending check below succeeds.
    state_api_epoch_valid_ = false;
    state_api_.discard_concrete_execution(bytes(concrete_marker_rlp.begin(), concrete_marker_rlp.end()));
    state_api_epoch_ = nextStateApiEpoch();
    report.state_api_epoch = state_api_epoch_;
    const auto descriptor = state_api_.get_last_committed_state_descriptor();
    report.committed_period = descriptor.blk_num;
    report.committed_state_root = toArray(descriptor.state_root);
    report.concrete_provenance_rlp = toRustBytes(state_api_.get_concrete_state_provenance());
    if (const auto pending = state_api_.get_pending_concrete_execution()) {
      report.pending_concrete_marker_rlp = toRustBytes(*pending);
    }
    report.succeeded = report.pending_concrete_marker_rlp.empty();
    if (!report.succeeded) report.error_code = rust::String("FINAL_CHAIN_CONCRETE_DISCARD_REOPEN_MISMATCH");
    state_api_epoch_valid_ = report.succeeded;
  } catch (const std::exception& error) {
    report.state_api_epoch = 0;
    report.error_code = rust::String(std::string("FINAL_CHAIN_CONCRETE_DISCARD_FAILED: ") + error.what());
  }
  return report;
}

std::shared_ptr<const final_chain::BlockHeader> ExternalEvmStateOwner::blockHeader(EthBlockNumber block_number) const {
  const auto view = (*application()->queryClient())->consensus_query_final_chain_block_by_number(block_number);
  if (!view.found) return nullptr;
  const auto encoded = bytes(view.header_rlp.begin(), view.header_rlp.end());
  return final_chain::BlockHeader::fromRLP(dev::RLP(encoded));
}

EthBlockNumber ExternalEvmStateOwner::lastBlockNumber() const {
  return (*application()->queryClient())->consensus_query_final_chain_last_block_number();
}

h256 ExternalEvmStateOwner::blockHash(EthBlockNumber block_number) const {
  std::shared_ptr<ConsensusApplication> bound_application;
  {
    const std::scoped_lock lock(application_mutex_);
    bound_application = application_.lock();
  }
  // StateAPI may ask for a block hash while opening the database, before the
  // native root can be restored from its descriptor. Genesis/open-time lookups
  // retain the legacy zero-hash callback; every post-bind operation queries the
  // canonical native header index.
  if (!bound_application) return ZeroHash();
  const auto view = (*bound_application->queryClient())->consensus_query_final_chain_block_by_number(block_number);
  return view.found ? h256(view.hash.data(), h256::ConstructFromPointer) : ZeroHash();
}

std::optional<state_api::Account> ExternalEvmStateOwner::account(const addr_t& address,
                                                                 std::optional<EthBlockNumber> block_number) const {
  state_api::StateDescriptor descriptor;
  {
    const std::scoped_lock lock(mutex_);
    ensureReadableLocked();
    descriptor = state_api_.get_last_committed_state_descriptor();
  }
  const auto requested_block = block_number.value_or(lastBlockNumber());
  if (requested_block <= descriptor.blk_num) {
    try {
      const std::scoped_lock lock(mutex_);
      ensureReadableLocked();
      return state_api_.get_account(requested_block, address);
    } catch (const state_api::ErrFutureBlock&) {
      return std::nullopt;
    }
  }

  // Native-only blocks do not mutate concrete EVM state. Read the latest
  // committed StateAPI snapshot instead of exposing a second native account
  // service through CXX.
  const std::scoped_lock lock(mutex_);
  ensureReadableLocked();
  return state_api_.get_account(descriptor.blk_num, address);
}

state_api::ExecutionResult ExternalEvmStateOwner::call(const state_api::EVMTransaction& transaction,
                                                       std::optional<EthBlockNumber> block_number) const {
  const auto descriptor = lastCommittedStateDescriptor();
  const auto requested_block = block_number.value_or(lastBlockNumber());
  const auto dpos_contract_address = addr_t("0x00000000000000000000000000000000000000FE");
  if (transaction.to && *transaction.to == dpos_contract_address) {
    return application()->call(transaction, requested_block);
  }
  const auto evm_block = std::min(requested_block, descriptor.blk_num);
  const auto header = blockHeader(evm_block);
  if (!header) throw std::runtime_error("Future block");
  try {
    const std::scoped_lock lock(mutex_);
    ensureReadableLocked();
    return state_api_.dry_run_transaction(
        header->number, {header->author, header->gas_limit, header->timestamp, final_chain::BlockHeader::difficulty()},
        transaction);
  } catch (const state_api::ErrFutureBlock& error) {
    state_api::ExecutionResult result;
    result.consensus_err = error.what();
    return result;
  }
}

HistoricalGasBatch ExternalEvmStateOwner::estimateDagTransactionGas(
    const HistoricalGasBatch& request) const {
  HistoricalGasBatch report{};
  report.effect_id = request.effect_id;
  report.proposal_period = request.proposal_period;
  for (const auto& hash : request.hashes) report.hashes.push_back(hash);
  try {
    if (request.hashes.size() != request.transactions.size()) {
      report.error_code = "DAG_GAS_TRANSACTION_COUNT_MISMATCH";
      return report;
    }
    report.observed_block = lastBlockNumber();
    report.gas_used.reserve(request.hashes.size());
    report.result_rlps.reserve(request.hashes.size());
    for (size_t index = 0; index < request.hashes.size(); ++index) {
      const auto transaction = std::make_shared<Transaction>(request.transactions[index]);
      if (transaction->getHash() != request.hashes[index]) {
        report.gas_used.clear();
        report.result_rlps.clear();
        report.error_code = "DAG_GAS_TRANSACTION_HASH_MISMATCH";
        return report;
      }
      const auto result =
          call(state_api::EVMTransaction{transaction->getSender(), transaction->getGasPrice(),
                                         transaction->getReceiver(), transaction->getNonce(), transaction->getValue(),
                                         transaction->getGas(), transaction->getData()},
               request.proposal_period);
      report.gas_used.push_back(result.gas_used);
      report.result_rlps.push_back(util::rlp_enc(result));
    }
    report.succeeded = true;
  } catch (const std::exception& error) {
    report.gas_used.clear();
    report.result_rlps.clear();
    report.error_code = std::string("DAG_GAS_ESTIMATION_FAILED: ") + error.what();
  }
  return report;
}

void ExternalEvmStateOwner::prune(EthBlockNumber block_number) {
  const auto first_header_to_keep = blockHeader(block_number);
  if (!first_header_to_keep) return;
  {
    const std::scoped_lock lock(mutex_);
    ensureReadableLocked();
    const auto evm_head = state_api_.get_last_committed_state_descriptor().blk_num;
    if (evm_head >= first_header_to_keep->number) {
      std::vector<h256> roots_to_keep;
      for (auto header = first_header_to_keep; header && header->number <= evm_head;
           header = blockHeader(header->number + 1)) {
        roots_to_keep.push_back(header->state_root);
      }
      state_api_.prune(roots_to_keep, first_header_to_keep->number);
    }
  }
}

}  // namespace taraxa

#endif  // RUSTAXA_ENABLE
