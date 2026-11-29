#ifdef RUSTAXA_ENABLE

#include "consensus/consensus_application.hpp"

#include <algorithm>
#include <array>
#include <cstddef>
#include <iterator>
#include <stdexcept>
#include <utility>

#include "common/encoding_rlp.hpp"
#include "config/config.hpp"
#include "consensus/native_config_projection.hpp"

namespace taraxa {
using production_config_detail::toBridgeU256;
namespace {

rust::Vec<uint8_t> toBridgeBytes(const dev::bytes& value) {
  rust::Vec<uint8_t> out;
  out.reserve(value.size());
  std::copy(value.begin(), value.end(), std::back_inserter(out));
  return out;
}

}  // namespace

ConsensusApplication::ConsensusApplication(rust::Box<rustaxa::BridgeConsensusApplication> service,
                                           std::shared_ptr<const HostNodeKeys> host_keys)
    : service_(std::move(service)),
      query_client_(std::make_shared<rust::Box<rustaxa::BridgeConsensusQueryApi>>(
          rustaxa::create_consensus_query_api(*service_))),
      host_keys_(std::move(host_keys)) {}

ConsensusApplication::~ConsensusApplication() = default;

PublicTransactionSubmissionResult ConsensusApplication::submitTransaction(const SharedTransaction& transaction,
                                                                          const FullNodeConfig&) const {
  if (!transaction) {
    throw std::invalid_argument("PUBLIC_TRANSACTION_MISSING");
  }

  auto report = rustaxa::consensus_application_submit_transaction(service(), toBridgeBytes(transaction->rlp()));
  auto result =
      PublicTransactionSubmissionResult{trx_hash_t(report.transaction_hash.data(), trx_hash_t::ConstructFromPointer),
                                        report.accepted, std::string(report.message), report.transaction_observed};
  if (result.transaction_observed) {
    transaction_observed_.emit(result.transaction_hash);
  }
  return result;
}

std::optional<state_api::Account> ConsensusApplication::getAccount(const addr_t& address,
                                                                   std::optional<EthBlockNumber> block_number) const {
  const auto account = (*query_client_)->consensus_query_finalized_account(
      rustaxa::FinalizedAccountField::Account, !block_number.has_value(), block_number.value_or(0), address.asArray(), {});
  if (!account.found) return std::nullopt;
  return state_api::Account{dev::fromBigEndian<u256>(bytes(account.nonce.begin(), account.nonce.end())),
                            dev::fromBigEndian<u256>(bytes(account.balance.begin(), account.balance.end())),
                            h256(account.storage_root.data(), h256::ConstructFromPointer),
                            h256(account.code_hash.data(), h256::ConstructFromPointer), account.code_size};
}

h256 ConsensusApplication::getAccountStorage(const addr_t& address, const u256& key,
                                             std::optional<EthBlockNumber> block_number) const {
  const auto word = (*query_client_)->consensus_query_finalized_account(
      rustaxa::FinalizedAccountField::Storage, !block_number.has_value(), block_number.value_or(0),
      address.asArray(), toBridgeU256(key)).storage_word;
  return h256(word.data(), h256::ConstructFromPointer);
}

bytes ConsensusApplication::getCode(const addr_t& address, std::optional<EthBlockNumber> block_number) const {
  const auto code = (*query_client_)->consensus_query_finalized_account(
      rustaxa::FinalizedAccountField::Code, !block_number.has_value(), block_number.value_or(0),
      address.asArray(), {}).code;
  return {code.begin(), code.end()};
}

state_api::ExecutionResult ConsensusApplication::call(const state_api::EVMTransaction& transaction,
                                                      std::optional<EthBlockNumber> block_number) const {
  const auto period = block_number ? *block_number : (*query_client_)->consensus_query_final_chain_last_block_number();
  return queryFinalizedCall(transaction, period);
}

state_api::ExecutionResult ConsensusApplication::queryFinalizedCall(const state_api::EVMTransaction& transaction,
                                                                    EthBlockNumber block_number) const {
  rustaxa::FinalChainNativeCall request{};
  request.block_number = block_number;
  request.sender = transaction.from.asArray();
  request.receiver_found = transaction.to.has_value();
  if (transaction.to) request.receiver = transaction.to->asArray();
  request.value = toBridgeBytes(dev::toBigEndian(u256(transaction.value)));
  request.gas_price = toBridgeBytes(dev::toBigEndian(transaction.gas_price));
  request.gas_limit = transaction.gas;
  request.input = toBridgeBytes(transaction.input);
  const auto outcome = (*query_client_)->consensus_query_final_chain_native_call(std::move(request), {});
  state_api::ExecutionResult result;
  result.code_retval.assign(outcome.code_retval.begin(), outcome.code_retval.end());
  result.logs.reserve(outcome.logs.size());
  for (const auto& log : outcome.logs) {
    auto& converted = result.logs.emplace_back();
    converted.address = addr_t(log.address.data(), addr_t::ConstructFromPointer);
    converted.topics.reserve(log.topics.size());
    for (const auto& topic : log.topics) {
      converted.topics.emplace_back(topic.topic.data(), h256::ConstructFromPointer);
    }
    converted.data.assign(log.data.begin(), log.data.end());
  }
  result.gas_used = outcome.gas_used;
  result.code_err = std::string(outcome.code_err);
  result.consensus_err = std::string(outcome.consensus_err);
  return result;
}

std::string ConsensusApplication::trace(std::vector<state_api::EVMTransaction> state_transactions,
                                        std::vector<state_api::EVMTransaction> transactions,
                                        EthBlockNumber block_number, std::optional<state_api::Tracing> params) const {
  dev::RLPStream stream;
  if (params) {
    util::rlp_tuple(stream, state_transactions, transactions, *params);
  } else {
    util::rlp_tuple(stream, state_transactions, transactions);
  }
  const auto& encoded = stream.out();
  rustaxa::FinalChainNativeCall request{};
  request.block_number = block_number;
  const auto outcome = (*query_client_)->consensus_query_final_chain_native_call(
      std::move(request), rust::Slice<const uint8_t>(encoded.data(), encoded.size()));
  return {outcome.code_retval.begin(), outcome.code_retval.end()};
}

ConsensusRuntimeStatus ConsensusApplication::runtimeStatus() const {
  const auto status = rustaxa::consensus_application_live_status(service());
  return {status.period,
          static_cast<PbftRound>(status.round),
          static_cast<PbftStep>(status.step),
          status.finalized_chain_size,
          status.syncing_period,
          static_cast<size_t>(status.sync_queue_size),
          status.has_current_node_votes ? std::optional{status.current_node_votes} : std::nullopt,
          status.has_total_eligible_votes ? std::optional{status.total_eligible_votes} : std::nullopt};
}

std::optional<uint64_t> ConsensusApplication::currentNodeVotesCount() const {
  return runtimeStatus().current_node_votes;
}

std::optional<uint64_t> ConsensusApplication::currentDposTotalVotesCount() const {
  return runtimeStatus().total_eligible_votes;
}

void ConsensusApplication::pruneLightHistory(PbftPeriod end_period_exclusive, uint64_t dag_level_to_keep,
                                             bool live_cleanup, uint64_t non_block_periods_to_keep) const {
  rustaxa::LightHistoryPruneRequest request;
  request.end_period_exclusive = end_period_exclusive;
  // Legacy DeleteRange used `dag_level_to_keep - 1` as its exclusive end. Preserve that retained-level boundary.
  request.first_retained_dag_level = dag_level_to_keep == 0 ? 0 : dag_level_to_keep - 1;
  request.live_cleanup = live_cleanup;
  request.non_block_periods_to_keep = non_block_periods_to_keep;
  rustaxa::consensus_application_prune_light_history(service(), request);
}

}  // namespace taraxa

#endif  // RUSTAXA_ENABLE
