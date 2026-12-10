//! Strict codecs for StateAPI concrete projection, provenance, and markers.
//!
//! StateAPI owns a concrete EVM/state-db leaf and returns these values only as
//! canonical RLP bytes. Rust verifies their exact database/chain/generation
//! identity, digests, roots, ordering, and duplicates. Consensus precompile
//! invocations and rewards inputs are then replayed independently; raw account
//! and storage rows are evidence and account synchronization inputs, not a
//! substitute for Rust DPoS/slashing semantics.

mod decoding;
pub use decoding::decode_concrete_state_projection;
pub(crate) use decoding::decode_trie_roots_projection;

use anyhow::ensure;
use rlp::{Rlp, RlpStream};

use rustaxa_types::codec::rlp::concrete_lifecycle::{
    append_identity, append_state, decode_identity, decode_state,
};
pub use rustaxa_types::codec::rlp::concrete_lifecycle::{
    concrete_state_bytes_digest, decode_concrete_execution_marker,
    decode_concrete_state_provenance, encode_concrete_execution_marker,
    encode_concrete_state_provenance,
};
pub use rustaxa_types::concrete_lifecycle::{
    FINAL_CHAIN_CONCRETE_PROJECTION_VERSION, FinalChainConcreteExecutionMarker,
    FinalChainConcreteIdentity, FinalChainConcreteState, FinalChainConcreteStateProvenance,
};

use crate::rewards_stats::RewardsStatsPeriodRlp;
use crate::{
    FinalChainEvmLog, FinalChainEvmLogTopic, FinalChainEvmTransactionInput,
    FinalChainEvmTransactionResult,
};

/// Invocation completed without a reverted containing frame.
pub const FINAL_CHAIN_CONCRETE_INVOCATION_NORMAL: u8 = 0;
/// Invocation's own frame reverted, while legacy precompile writes survived.
pub const FINAL_CHAIN_CONCRETE_INVOCATION_OWN_FRAME_REVERTED: u8 = 1;
/// An enclosing frame reverted, while legacy precompile writes survived.
pub const FINAL_CHAIN_CONCRETE_INVOCATION_PARENT_FRAME_REVERTED: u8 = 2;

/// One account value in a transaction effect or at the post-rewards root.
///
/// Rows are strictly address-ordered. Empty bytes encode account deletion.
/// Non-empty values use the five-field physical account shape. A V2
/// transaction effect leaves its storage root field empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainConcreteAccountProjection {
    pub address: [u8; 20],
    pub raw_account_rlp: Vec<u8>,
}

/// One slot in the complete monotonic DPoS/slashing raw storage catalog.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainConcreteStorageProjection {
    pub contract: [u8; 20],
    pub key: [u8; 32],
    /// Empty bytes encode absence; otherwise this is the raw stored value.
    pub value: Vec<u8>,
}

/// One ordered, revert-aware concrete DPoS/slashing invocation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainConcreteInvocation {
    pub transaction_index: u64,
    pub sequence: u64,
    pub depth: u16,
    pub call_type: u8,
    pub caller: [u8; 20],
    pub contract: [u8; 20],
    pub value: Vec<u8>,
    pub input: Vec<u8>,
    pub output: Vec<u8>,
    pub supplied_gas: u64,
    pub required_gas: u64,
    pub gas_used: u64,
    pub error: String,
    pub logs: Vec<FinalChainEvmLog>,
    pub disposition: u8,
}

/// Per-transaction concrete effects in execution order.
///
/// Effects are contiguous from index zero. Account and storage rows are sorted,
/// invocation order is strict, and the concatenated invocation lists must equal
/// the projection-wide transcript byte-for-byte.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainConcreteTransactionEffect {
    pub index: u64,
    pub transaction_rlp: Vec<u8>,
    pub execution_result_rlp: Vec<u8>,
    /// V1 commits to an intermediate trie root. V2 uses the next period and
    /// predecessor root as a logical state identity.
    pub intermediate_state: FinalChainConcreteState,
    pub accounts: Vec<FinalChainConcreteAccountProjection>,
    pub storage: Vec<FinalChainConcreteStorageProjection>,
    pub invocations: Vec<FinalChainConcreteInvocation>,
}

/// Evidence used for each transaction in a concrete projection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u64)]
pub enum FinalChainConcreteProjectionVersion {
    #[default]
    TrieRoots = FINAL_CHAIN_CONCRETE_PROJECTION_VERSION,
    LogicalEffects = 2,
}

impl FinalChainConcreteProjectionVersion {
    /// Binds the concrete marker and provenance to the request and evidence version.
    pub fn plan_hash(self, request_digest: [u8; 32]) -> [u8; 32] {
        match self {
            Self::TrieRoots => request_digest,
            Self::LogicalEffects => {
                use tiny_keccak::{Hasher, Keccak};

                let mut digest = Keccak::v256();
                digest.update(b"rustaxa-final-chain-concrete-plan-v2");
                digest.update(&request_digest);
                let mut hash = [0; 32];
                digest.finalize(&mut hash);
                hash
            }
        }
    }
}

/// Root-bound concrete result spanning transactions and rewards.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainConcreteStateProjection {
    pub version: FinalChainConcreteProjectionVersion,
    pub identity: FinalChainConcreteIdentity,
    pub generation: u64,
    pub plan_hash: [u8; 32],
    pub prior_state: FinalChainConcreteState,
    pub post_transaction_state: FinalChainConcreteState,
    pub post_rewards_state: FinalChainConcreteState,
    pub transaction_effects: Vec<FinalChainConcreteTransactionEffect>,
    pub accounts: Vec<FinalChainConcreteAccountProjection>,
    pub storage: Vec<FinalChainConcreteStorageProjection>,
    pub invocations: Vec<FinalChainConcreteInvocation>,
    pub rewards_input: Vec<u8>,
    pub catalog_hash: [u8; 32],
}

/// Hashes canonical projection bytes using the domain for their evidence version.
pub fn concrete_projection_digest(
    version: FinalChainConcreteProjectionVersion,
    bytes: &[u8],
) -> [u8; 32] {
    match version {
        FinalChainConcreteProjectionVersion::TrieRoots => concrete_state_bytes_digest(bytes),
        FinalChainConcreteProjectionVersion::LogicalEffects => {
            use tiny_keccak::{Hasher, Keccak};

            let mut digest = Keccak::v256();
            digest.update(b"rustaxa-final-chain-concrete-projection-v2");
            digest.update(bytes);
            let mut hash = [0; 32];
            digest.finalize(&mut hash);
            hash
        }
    }
}

/// Encodes a transaction account without a storage trie commitment.
pub fn encode_logical_transaction_account(physical_rlp: &[u8]) -> anyhow::Result<Vec<u8>> {
    if physical_rlp.is_empty() {
        return Ok(Vec::new());
    }
    rustaxa_storage::decode_physical_account(physical_rlp)?;
    let account = Rlp::new(physical_rlp);
    let mut stream = RlpStream::new_list(5);
    for index in 0..5 {
        if index == 2 {
            stream.append_empty_data();
        } else {
            stream.append_raw(account.at(index)?.as_raw(), 1);
        }
    }
    Ok(stream.out().to_vec())
}

/// Validates a projection/provenance pair against expected execution facts.
///
/// The pair must share one identity/generation/plan/catalog, provenance must
/// digest the exact projection bytes, and all state roots must match the
/// session-owned concrete lineage. Transaction/reward hashes are caller-owned
/// identities and are checked independently rather than inferred from roots.
#[allow(
    clippy::too_many_arguments,
    reason = "Pair validation compares independent projection, state, and chain identity inputs."
)]
pub fn validate_concrete_state_pair(
    projection_rlp: &[u8],
    provenance_rlp: &[u8],
    expected_plan_hash: [u8; 32],
    expected_period: u64,
    expected_prior_root: [u8; 32],
    expected_post_transaction_root: [u8; 32],
    expected_post_rewards_root: [u8; 32],
    expected_transactions_hash: [u8; 32],
    expected_rewards_hash: [u8; 32],
) -> anyhow::Result<(
    FinalChainConcreteStateProjection,
    FinalChainConcreteStateProvenance,
)> {
    let projection = decode_concrete_state_projection(projection_rlp)?;
    let provenance = decode_concrete_state_provenance(provenance_rlp)?;
    ensure!(
        projection.identity == provenance.identity,
        "concrete pair identity mismatch"
    );
    ensure!(
        projection.generation == provenance.generation,
        "concrete pair generation mismatch"
    );
    ensure!(
        projection.plan_hash == expected_plan_hash && provenance.plan_hash == expected_plan_hash,
        "concrete pair plan hash mismatch"
    );
    ensure!(
        projection.prior_state.period.checked_add(1) == Some(expected_period),
        "concrete pair prior period mismatch"
    );
    ensure!(
        projection.prior_state.root == expected_prior_root,
        "concrete pair prior root mismatch"
    );
    ensure!(
        projection.post_transaction_state.period == expected_period
            && projection.post_transaction_state.root == expected_post_transaction_root,
        "concrete pair post-transaction state mismatch"
    );
    ensure!(
        projection.post_rewards_state.period == expected_period
            && projection.post_rewards_state.root == expected_post_rewards_root,
        "concrete pair post-rewards state mismatch"
    );
    ensure!(
        provenance.committed_state.period == expected_period
            && provenance.committed_state.root == expected_post_rewards_root,
        "concrete pair committed state mismatch"
    );
    ensure!(
        provenance.transactions_hash == expected_transactions_hash,
        "concrete pair transactions hash mismatch"
    );
    ensure!(
        provenance.rewards_hash == expected_rewards_hash,
        "concrete pair rewards hash mismatch"
    );
    ensure!(
        provenance.projection_hash
            == concrete_projection_digest(projection.version, projection_rlp),
        "concrete pair projection hash mismatch"
    );
    ensure!(
        provenance.catalog_hash == projection.catalog_hash,
        "concrete pair catalog hash mismatch"
    );
    Ok((projection, provenance))
}

/// Canonically encodes a projection. Public callers normally receive bytes
/// from StateAPI; this encoder exists for fake-port and differential fixtures.
pub fn encode_concrete_state_projection(projection: &FinalChainConcreteStateProjection) -> Vec<u8> {
    let mut stream = RlpStream::new_list(13);
    stream.append(&(projection.version as u64));
    append_identity(&mut stream, projection.identity);
    stream.append(&projection.generation);
    stream.append(&projection.plan_hash.as_slice());
    append_state(&mut stream, projection.prior_state);
    append_state(&mut stream, projection.post_transaction_state);
    append_state(&mut stream, projection.post_rewards_state);
    stream.begin_list(projection.transaction_effects.len());
    for effect in &projection.transaction_effects {
        stream.begin_list(7);
        stream.append(&effect.index);
        stream.append(&effect.transaction_rlp);
        stream.append(&effect.execution_result_rlp);
        append_state(&mut stream, effect.intermediate_state);
        append_accounts(&mut stream, &effect.accounts);
        append_storage(&mut stream, &effect.storage);
        append_invocations(&mut stream, &effect.invocations);
    }
    append_accounts(&mut stream, &projection.accounts);
    append_storage(&mut stream, &projection.storage);
    append_invocations(&mut stream, &projection.invocations);
    stream.append(&projection.rewards_input);
    stream.append(&projection.catalog_hash.as_slice());
    stream.out().to_vec()
}

fn append_accounts(stream: &mut RlpStream, accounts: &[FinalChainConcreteAccountProjection]) {
    stream.begin_list(accounts.len());
    for account in accounts {
        stream.begin_list(2);
        stream.append(&account.address.as_slice());
        stream.append(&account.raw_account_rlp);
    }
}

fn append_storage(stream: &mut RlpStream, storage: &[FinalChainConcreteStorageProjection]) {
    stream.begin_list(storage.len());
    for row in storage {
        stream.begin_list(3);
        stream.append(&row.contract.as_slice());
        stream.append(&row.key.as_slice());
        stream.append(&row.value);
    }
}

fn append_invocations(stream: &mut RlpStream, invocations: &[FinalChainConcreteInvocation]) {
    stream.begin_list(invocations.len());
    for call in invocations {
        stream.begin_list(15);
        stream.append(&call.transaction_index);
        stream.append(&call.sequence);
        stream.append(&call.depth);
        stream.append(&call.call_type);
        stream.append(&call.caller.as_slice());
        stream.append(&call.contract.as_slice());
        stream.append(&call.value);
        stream.append(&call.input);
        stream.append(&call.output);
        stream.append(&call.supplied_gas);
        stream.append(&call.required_gas);
        stream.append(&call.gas_used);
        stream.append(&call.error);
        stream.begin_list(call.logs.len());
        for log in &call.logs {
            stream.begin_list(3);
            stream.append(&log.address.as_slice());
            stream.begin_list(log.topics.len());
            for topic in &log.topics {
                stream.append(&topic.topic.as_slice());
            }
            stream.append(&log.data);
        }
        stream.append(&call.disposition);
    }
}

/// Derives the catalog hash from sorted `(address,key)` identities exactly as
/// StateAPI does; values are intentionally excluded from this inventory hash.
pub fn concrete_storage_catalog_hash(storage: &[FinalChainConcreteStorageProjection]) -> [u8; 32] {
    rustaxa_types::codec::rlp::concrete_lifecycle::concrete_storage_slot_catalog_hash(
        storage.iter().map(
            |row| rustaxa_types::concrete_lifecycle::ConcreteStorageSlot {
                address: row.contract,
                key: row.key,
            },
        ),
    )
}

fn decode_accounts(rlp: &Rlp<'_>) -> anyhow::Result<Vec<FinalChainConcreteAccountProjection>> {
    let mut accounts: Vec<FinalChainConcreteAccountProjection> = Vec::new();
    for entry in rlp.iter() {
        ensure!(
            entry.item_count()? == 2,
            "concrete account projection must contain two fields"
        );
        let account = FinalChainConcreteAccountProjection {
            address: fixed::<20>(&entry.at(0)?, "projection account address")?,
            raw_account_rlp: entry.val_at(1)?,
        };
        if let Some(previous) = accounts.last() {
            ensure!(
                previous.address < account.address,
                "concrete account projection is unordered or duplicated"
            );
        }
        accounts.push(account);
    }
    Ok(accounts)
}

fn decode_storage(rlp: &Rlp<'_>) -> anyhow::Result<Vec<FinalChainConcreteStorageProjection>> {
    let mut storage: Vec<FinalChainConcreteStorageProjection> = Vec::new();
    for entry in rlp.iter() {
        ensure!(
            entry.item_count()? == 3,
            "concrete storage projection must contain three fields"
        );
        let row = FinalChainConcreteStorageProjection {
            contract: fixed::<20>(&entry.at(0)?, "projection storage contract")?,
            key: fixed::<32>(&entry.at(1)?, "projection storage key")?,
            value: entry.val_at(2)?,
        };
        ensure!(
            row.contract == crate::final_chain::DPOS_CONTRACT_ADDRESS
                || row.contract == crate::final_chain::SLASHING_CONTRACT_ADDRESS,
            "concrete storage projection contains non-consensus contract"
        );
        if let Some(previous) = storage.last() {
            ensure!(
                (previous.contract, previous.key) < (row.contract, row.key),
                "concrete storage projection is unordered or duplicated"
            );
        }
        storage.push(row);
    }
    Ok(storage)
}

fn decode_invocations(rlp: &Rlp<'_>) -> anyhow::Result<Vec<FinalChainConcreteInvocation>> {
    let mut invocations: Vec<FinalChainConcreteInvocation> = Vec::new();
    for call in rlp.iter() {
        ensure!(
            call.item_count()? == 15,
            "concrete invocation must contain fifteen fields"
        );
        let disposition = call.val_at(14)?;
        ensure!(
            disposition <= FINAL_CHAIN_CONCRETE_INVOCATION_PARENT_FRAME_REVERTED,
            "concrete invocation disposition is invalid"
        );
        let mut logs = Vec::new();
        for log in call.at(13)?.iter() {
            ensure!(
                log.item_count()? == 3,
                "concrete invocation log must contain three fields"
            );
            let topics = log
                .at(1)?
                .iter()
                .map(|topic| {
                    Ok(FinalChainEvmLogTopic {
                        topic: fixed::<32>(&topic, "invocation log topic")?,
                    })
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            logs.push(FinalChainEvmLog {
                address: fixed::<20>(&log.at(0)?, "invocation log address")?,
                topics,
                data: log.val_at(2)?,
            });
        }
        let invocation = FinalChainConcreteInvocation {
            transaction_index: call.val_at(0)?,
            sequence: call.val_at(1)?,
            depth: call.val_at(2)?,
            call_type: call.val_at(3)?,
            caller: fixed::<20>(&call.at(4)?, "invocation caller")?,
            contract: fixed::<20>(&call.at(5)?, "invocation contract")?,
            value: call.val_at(6)?,
            input: call.val_at(7)?,
            output: call.val_at(8)?,
            supplied_gas: call.val_at(9)?,
            required_gas: call.val_at(10)?,
            gas_used: call.val_at(11)?,
            error: call.val_at(12)?,
            logs,
            disposition,
        };
        ensure!(
            invocation.contract == crate::final_chain::DPOS_CONTRACT_ADDRESS
                || invocation.contract == crate::final_chain::SLASHING_CONTRACT_ADDRESS,
            "concrete provenance contains non-consensus invocation"
        );
        if let Some(previous) = invocations.last() {
            ensure!(
                (previous.transaction_index, previous.sequence)
                    < (invocation.transaction_index, invocation.sequence),
                "concrete invocations are unordered or duplicated"
            );
        }
        invocations.push(invocation);
    }
    Ok(invocations)
}

fn fixed<const N: usize>(rlp: &Rlp<'_>, field: &str) -> anyhow::Result<[u8; N]> {
    let bytes = rlp.data()?;
    ensure!(bytes.len() == N, "{field} must contain {N} bytes");
    let mut result = [0; N];
    result.copy_from_slice(bytes);
    Ok(result)
}

/// Encodes the StateAPI `vm.Transaction` value independently from the signed
/// canonical transaction envelope. StateAPI records this seven-field execution
/// input in each concrete per-transaction effect. The caller supplies an already
/// selected transaction; this codec performs no admission or execution checks.
/// The full nonce is preserved. An absent receiver is empty RLP data. Hash,
/// signature, position and system classification are not StateAPI fields.
pub fn encode_concrete_evm_transaction(transaction: &FinalChainEvmTransactionInput) -> Vec<u8> {
    encode_concrete_evm_transaction_fields(
        transaction.sender,
        transaction.gas_price,
        transaction.receiver,
        &transaction.nonce,
        transaction.value,
        transaction.gas_limit,
        &transaction.data,
    )
}

/// Encodes the seven StateAPI transaction fields in their canonical order.
/// Both publication and replay borrow the calldata and preserve the full nonce.
pub fn encode_concrete_evm_transaction_fields(
    sender: [u8; 20],
    gas_price: rustaxa_types::FinalChainGasPrice,
    receiver: Option<[u8; 20]>,
    nonce: &rustaxa_types::FinalChainNonce,
    value: rustaxa_types::FinalChainTransactionValue,
    gas_limit: rustaxa_types::FinalChainGas,
    data: &[u8],
) -> Vec<u8> {
    let mut stream = RlpStream::new_list(7);
    stream.append(&sender.as_slice());
    stream.append(&gas_price.as_u256());
    if let Some(receiver) = receiver {
        stream.append(&receiver.as_slice());
    } else {
        stream.append_empty_data();
    }
    stream.append(&nonce.to_bytes());
    stream.append(&value.as_u256());
    stream.append(&gas_limit.as_u64());
    stream.append(&data);
    stream.out().to_vec()
}

/// Encodes the exact six-field StateAPI execution result, independently of the receipt.
///
/// Preserves output, attempted creation address, ordered logs/topics, gas used and
/// both error payloads. No creation address encodes as twenty zero bytes. The
/// caller remains responsible for validating status, cumulative gas and receipt
/// consistency; none of those derived fields participates in this encoding.
pub fn encode_concrete_execution_result(result: &FinalChainEvmTransactionResult) -> Vec<u8> {
    let mut stream = RlpStream::new_list(6);
    stream.append(&result.output);
    stream.append(&result.new_contract_address.unwrap_or_default().as_slice());
    stream.begin_list(result.logs.len());
    for log in &result.logs {
        stream.begin_list(3);
        stream.append(&log.address.as_slice());
        stream.begin_list(log.topics.len());
        for topic in &log.topics {
            stream.append(&topic.topic.as_slice());
        }
        stream.append(&log.data);
    }
    stream.append(&result.gas_used.as_u64());
    stream.append(&result.code_error);
    stream.append(&result.consensus_error);
    stream.out().to_vec()
}

/// Encodes the ordered StateAPI rewards input as a list of canonical period-stat RLPs.
///
/// Inputs must already be validated `RewardsStatsPeriodRlp` values from the Rust
/// rewards planner. This encoding preserves each inner value verbatim, including
/// order; it does not decode, authorize, sort or recompute the supplied facts.
/// Empty input yields the empty RLP list, with no C API wrapper structure.
pub fn encode_concrete_rewards_input(stats: &[RewardsStatsPeriodRlp]) -> Vec<u8> {
    let mut stream = rlp::RlpStream::new_list(stats.len());
    for stat in stats {
        stream.append_raw(&stat.data, 1);
    }
    stream.out().to_vec()
}

#[cfg(test)]
mod tests;
