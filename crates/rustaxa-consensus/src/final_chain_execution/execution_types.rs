//! Defines ordered execution input, results, and the session report contract.

use super::*;

/// Complete FinalChain execution request owned by a runtime session.
///
/// The execution mode selects the commit path. The transaction list alone
/// cannot select native execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinalChainExecutionRequest {
    pub pbft_block_rlp: Vec<u8>,
    pub transactions: Vec<FinalizationTransaction>,
    pub finalized_dag_blocks: Vec<FinalizationDagBlock>,
    pub blocks_per_year: u32,
    pub cert_votes: Vec<RewardCertVoteFact>,
    pub block_gas_limit: FinalChainGas,
    pub mode: u8,
}

/// One transaction in the ordered block execution stream.
///
/// System transactions follow all regular transactions. The executor must
/// return matching positions and hashes for the entire sequence, including
/// native transfers and native contract calls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinalChainEvmTransactionInput {
    pub position: FinalChainTransactionPosition,
    pub hash: [u8; 32],
    pub sender: [u8; 20],
    pub receiver: Option<[u8; 20]>,
    pub nonce: FinalChainNonce,
    pub value: FinalChainTransactionValue,
    pub gas_price: FinalChainGasPrice,
    pub gas_limit: FinalChainGas,
    pub data: Vec<u8>,
    pub rlp: Vec<u8>,
    pub kind: u8,
    pub is_system: bool,
}

/// External EVM execution request emitted by a FinalChain runtime session.
///
/// `request_id` is deterministic over the exact concrete prior descriptor and
/// ordered transaction stream and must be echoed by the executor report. The
/// request exposes no state-trie handle; the concrete leaf receives only the
/// period, prior root, block facts, and canonical transactions it must execute.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainEvmExecutionRequest {
    pub request_id: [u8; 32],
    /// Process-local identity of the executor instance.
    pub state_api_epoch: u64,
    pub period: FinalChainBlockNumber,
    /// Exact concrete descriptor from which this transition must start.
    ///
    /// It is bound into `request_id`; a plan prepared against another root is
    /// a different operation even when the PBFT block and transactions match.
    pub prior_state: FinalChainExternalEvmCommittedStateDescriptor,
    /// Marker the executor must persist before block execution.
    pub concrete_marker_rlp: Vec<u8>,
    /// Rust-owned plan identity echoed by every later concrete leaf.
    pub concrete_plan_hash: [u8; 32],
    /// Digest of the exact canonical ordered transaction stream.
    pub transactions_hash: [u8; 32],
    /// Digest of the deterministic rewards inputs known before execution.
    pub rewards_hash: [u8; 32],
    pub block_author: [u8; 20],
    pub timestamp: u64,
    pub block_gas_limit: FinalChainGas,
    pub transactions: Vec<FinalChainEvmTransactionInput>,
}

/// One log topic emitted by an external EVM transaction result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinalChainEvmLogTopic {
    pub topic: [u8; 32],
}

/// One structured log emitted by an external EVM transaction result.
///
/// The session uses these logs to check receipts and construct the bloom.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinalChainEvmLog {
    pub address: [u8; 20],
    pub topics: Vec<FinalChainEvmLogTopic>,
    pub data: Vec<u8>,
}

/// One transaction result reported by an external EVM executor.
///
/// The runtime validates identity, ordering, cumulative gas, typed receipt
/// agreement, and exact concrete transition roots. Reports do not alter
/// storage; only a later committed lifecycle descriptor can authorize the
/// Rust-owned publication path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinalChainEvmTransactionResult {
    pub position: FinalChainTransactionPosition,
    pub hash: [u8; 32],
    pub status: u8,
    pub gas_used: FinalChainGas,
    pub cumulative_gas_used: FinalChainGas,
    pub receipt_rlp: Vec<u8>,
    pub logs: Vec<FinalChainEvmLog>,
    pub new_contract_address: Option<[u8; 20]>,
    /// Exact EVM return bytes (`ExecutionResult::CodeRetval`) reported by the
    /// concrete executor. These bytes are not part of the receipt, so they must
    /// remain explicit to bind the host report to the durable projection.
    pub output: Vec<u8>,
    pub code_error: String,
    pub consensus_error: String,
}

/// External EVM execution report returned to a runtime session.
///
/// Reports are validated against the exact request emitted by the session.
/// Successful reports are still rejected for commit until EVM state-root and
/// receipt parity are wired and covered by differential tests.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainEvmExecutionReport {
    pub request_id: [u8; 32],
    pub state_api_epoch: u64,
    pub status: u8,
    /// Concrete descriptor actually used by the executor. It must match the
    /// request exactly; reporting only a successful status is insufficient.
    pub prior_state: FinalChainExternalEvmCommittedStateDescriptor,
    pub concrete_marker_rlp: Vec<u8>,
    pub concrete_plan_hash: [u8; 32],
    pub transactions_hash: [u8; 32],
    pub rewards_hash: [u8; 32],
    /// Exact concrete root after the ordered transaction stream and before
    /// rewards. Synthetic or unavailable roots are rejected.
    pub post_transaction_state_root: [u8; 32],
    pub cumulative_gas_used: FinalChainGas,
    pub results: Vec<FinalChainEvmTransactionResult>,
}

/// Next action for a FinalChain execution session.
///
/// `status` describes the session state after producing the step. `action`
/// tells the caller what boundary to drive next. `evm_request` is populated only
/// when `action == FINAL_CHAIN_EXECUTION_ACTION_EXECUTE_EXTERNAL_EVM`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExecutionStep {
    pub status: u8,
    pub action: u8,
    pub period: FinalChainBlockNumber,
    pub external_evm_transaction_count: u64,
    pub evm_request: FinalChainEvmExecutionRequest,
    pub evm_rewards_request: FinalChainEvmRewardsRequest,
    pub system_transaction_request: FinalChainSystemTransactionRequest,
    pub error_code: String,
}

/// Result of committing a FinalChain execution session.
///
/// Successful native commits return the block header and receipts as RLP.
/// Rejected commits carry an error code.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainExecutionCommitReport {
    pub status: u8,
    pub period: FinalChainBlockNumber,
    pub block_header_rlp: Vec<u8>,
    pub receipts: Vec<Vec<u8>>,
    pub gas_used: FinalChainGas,
    pub executed_dag_blocks: u64,
    pub executed_transactions: u64,
    pub error_code: String,
}
