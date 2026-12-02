//! Plans system transactions and binds supplied bytes to the exact session.

use super::*;

/// Request for system transactions needed before external EVM execution.
///
/// Rust emits this request when arbitrary EVM work is present. The temporary
/// bridge owner answers by collecting bridge-contract state facts, asking Rust
/// to plan canonical system transaction RLPs, and reporting those exact RLPs
/// back through the session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainSystemTransactionRequest {
    pub request_id: [u8; 32],
    pub period: FinalChainBlockNumber,
    pub regular_transaction_count: u64,
}

/// System transaction RLPs reported by the bridge boundary.
///
/// The report is side-effect-free. Rust validates identity and period, decodes
/// every payload using the fixed Taraxa system sender, and rejects malformed
/// bytes before constructing the external EVM request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainSystemTransactionReport {
    pub request_id: [u8; 32],
    pub period: FinalChainBlockNumber,
    pub transactions: Vec<Vec<u8>>,
}

/// Bridge-contract state facts needed to plan external-EVM system transactions.
///
/// C++ still owns `StateAPI` reads and the `shouldFinalizeEpoch()` dry run.
/// Rust owns the deterministic gate and C++-compatible unsigned
/// `finalizeEpoch()` system transaction RLP construction from those facts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainSystemTransactionPlanFact {
    pub request_id: [u8; 32],
    pub period: FinalChainBlockNumber,
    pub is_pillar_block_period: bool,
    pub bridge_contract_address: [u8; 20],
    pub bridge_contract_found: bool,
    pub bridge_contract_has_code: bool,
    pub should_finalize_epoch: bool,
    pub system_account_nonce: FinalChainNonce,
    pub block_gas_limit: FinalChainGas,
}

/// Rust-planned system transaction RLPs for an external-EVM session.
///
/// The returned bytes are ready to report through
/// [`final_chain_execution_session_report_system_transactions`] and to
/// materialize temporarily as C++ `SystemTransaction` objects for `StateAPI`
/// execution. Rust does not read bridge state or execute EVM here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainSystemTransactionPlan {
    pub request_id: [u8; 32],
    pub period: FinalChainBlockNumber,
    pub transactions: Vec<Vec<u8>>,
}

/// Plans bridge-contract system transaction RLPs for external-EVM execution.
///
/// The planner consumes only typed facts supplied by the C++ `StateAPI`
/// boundary. It emits no transaction unless the period is a pillar block, the
/// configured bridge contract exists with code, and the C++ dry-run result says
/// the epoch should finalize. The happy path emits one unsigned legacy system
/// transaction that calls `finalizeEpoch()` on the bridge contract.
pub fn plan_external_evm_system_transactions(
    fact: FinalChainSystemTransactionPlanFact,
) -> Result<FinalChainSystemTransactionPlan, anyhow::Error> {
    if fact.bridge_contract_has_code && !fact.bridge_contract_found {
        anyhow::bail!("bridge contract cannot have code when it was not found");
    }
    if !fact.is_pillar_block_period
        || !fact.bridge_contract_found
        || !fact.bridge_contract_has_code
        || !fact.should_finalize_epoch
    {
        return Ok(FinalChainSystemTransactionPlan {
            request_id: fact.request_id,
            period: fact.period,
            transactions: Vec::new(),
        });
    }

    let system_nonce_bytes = fact.system_account_nonce.to_bytes();
    if system_nonce_bytes.len() > 32 {
        anyhow::bail!("FINAL_CHAIN_SYSTEM_NONCE_EXCEEDS_U256");
    }

    let transaction = encode_legacy_system_transaction(&LegacySystemTransactionInput {
        nonce: U256::from_big_endian(&system_nonce_bytes),
        value: U256::zero(),
        gas_price: U256::zero(),
        gas: fact.block_gas_limit.as_u64(),
        data: solidity_no_arg_call("finalizeEpoch()"),
        receiver: Some(H160::from(fact.bridge_contract_address)),
        chain_id: 0,
    });

    Ok(FinalChainSystemTransactionPlan {
        request_id: fact.request_id,
        period: fact.period,
        transactions: vec![transaction],
    })
}

/// Validates Rust-planned system transaction RLPs and constructs the
/// external EVM request over regular plus appended system transactions.
///
/// The function does not execute or persist system transactions. It decodes
/// canonical RLP bytes with the fixed Taraxa system sender, rejects malformed
/// reports, and includes the resulting facts in the EVM request identity so
/// stale executor reports cannot be replayed across different system payloads.
pub fn final_chain_execution_session_report_system_transactions(
    session: &mut FinalChainExecutionSession,
    report: FinalChainSystemTransactionReport,
) -> FinalChainExecutionStep {
    let system_transaction_count = report.transactions.len();
    final_chain_execution_session_report_system_transactions_with_count(
        session,
        report,
        system_transaction_count,
    )
}

pub(super) fn final_chain_execution_session_report_system_transactions_with_count(
    session: &mut FinalChainExecutionSession,
    report: FinalChainSystemTransactionReport,
    system_transaction_count: usize,
) -> FinalChainExecutionStep {
    if session.status != FINAL_CHAIN_EXECUTION_STATUS_WAITING_SYSTEM_TRANSACTIONS {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_SYSTEM_TRANSACTIONS_UNEXPECTED".to_string();
        return final_chain_execution_session_next(session);
    }
    let Some(request) = session.system_transaction_request.as_ref() else {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_SYSTEM_TRANSACTIONS_WITHOUT_REQUEST".to_string();
        return final_chain_execution_session_next(session);
    };
    if report.request_id != request.request_id {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_SYSTEM_TRANSACTIONS_REQUEST_ID_MISMATCH".to_string();
        return final_chain_execution_session_next(session);
    }
    if report.period != session.block_number {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = "FINAL_CHAIN_SYSTEM_TRANSACTIONS_PERIOD_MISMATCH".to_string();
        return final_chain_execution_session_next(session);
    }

    if let Err(error_code) = validate_combined_transaction_count(
        session.request.transactions.len(),
        system_transaction_count,
    ) {
        session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
        session.error_code = error_code.to_string();
        return final_chain_execution_session_next(session);
    }
    let regular_transactions =
        classify_ordered_execution_transactions(&session.request.transactions)
            .expect("session constructor validates transaction positions");
    let system_transactions =
        match decode_system_transaction_inputs(regular_transactions.len(), &report.transactions) {
            Ok(transactions) => transactions,
            Err(error) => {
                session.status = FINAL_CHAIN_EXECUTION_STATUS_REJECTED;
                session.error_code = format!("FINAL_CHAIN_SYSTEM_TRANSACTIONS_INVALID: {error:#}");
                return final_chain_execution_session_next(session);
            }
        };
    let mut all_transactions = regular_transactions;
    all_transactions.extend(system_transactions.clone());
    let evm_request = FinalChainEvmExecutionRequest {
        request_id: execution_request_id(
            session.block_number,
            &session.metadata,
            session.request.block_gas_limit,
            FinalChainExternalEvmCommittedStateDescriptor::default(),
            &all_transactions,
        ),
        state_api_epoch: 0,
        period: session.block_number,
        prior_state: FinalChainExternalEvmCommittedStateDescriptor::default(),
        concrete_marker_rlp: Vec::new(),
        concrete_plan_hash: [0; 32],
        transactions_hash: [0; 32],
        rewards_hash: [0; 32],
        block_author: session.metadata.author.into(),
        timestamp: session.metadata.timestamp,
        block_gas_limit: session.request.block_gas_limit,
        transactions: all_transactions,
    };
    session.system_transactions = system_transactions;
    session.evm_request = Some(evm_request);
    session.status = FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM;
    session.error_code.clear();
    final_chain_execution_session_next(session)
}

/// Exact bridge-contract facts requested by the native FinalChain task.
///
/// The concrete executor fills only StateAPI-owned observations. Rust retains
/// system-transaction policy and canonical transaction encoding.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainSystemTransactionFactsRequest {
    pub request_id: [u8; 32],
    pub period: FinalChainBlockNumber,
    pub is_pillar_block_period: bool,
    pub bridge_contract_address: [u8; 20],
    pub block_gas_limit: FinalChainGas,
}

/// Validates leaf response identity before planning and binds owner-selected policy.
/// StateAPI observations are preserved; a mismatched request or period fails before
/// any system transaction can be selected or executed.
pub(super) fn bind_system_transaction_facts(
    request: &FinalChainSystemTransactionFactsRequest,
    mut facts: FinalChainSystemTransactionPlanFact,
) -> Result<FinalChainSystemTransactionPlanFact, anyhow::Error> {
    ensure!(
        facts.request_id == request.request_id && facts.period == request.period,
        "FINAL_CHAIN_SYSTEM_FACTS_IDENTITY_MISMATCH"
    );
    facts.is_pillar_block_period = request.is_pillar_block_period;
    facts.bridge_contract_address = request.bridge_contract_address;
    facts.block_gas_limit = request.block_gas_limit;
    Ok(facts)
}

pub(crate) fn decode_system_transaction_inputs(
    regular_transaction_count: usize,
    system_transaction_rlps: &[Vec<u8>],
) -> Result<Vec<FinalChainEvmTransactionInput>, anyhow::Error> {
    system_transaction_rlps
        .iter()
        .enumerate()
        .map(|(index, rlp)| {
            let envelope = LegacyTransactionEnvelope::decode_system(rlp)
                .context("decode external EVM system transaction")?;
            let sender = envelope
                .sender
                .ok_or_else(|| anyhow::anyhow!("system transaction sender missing"))?;
            let position = regular_transaction_count
                .checked_add(index)
                .ok_or_else(|| {
                    anyhow::anyhow!("FINAL_CHAIN_SYSTEM_TRANSACTION_POSITION_EXCEEDS_U32")
                })?;
            Ok(FinalChainEvmTransactionInput {
                position: FinalChainTransactionPosition::try_from(position).map_err(|_| {
                    anyhow::anyhow!("FINAL_CHAIN_SYSTEM_TRANSACTION_POSITION_EXCEEDS_U32")
                })?,
                hash: envelope.hash.into(),
                sender: sender.into(),
                receiver: envelope.receiver.map(Into::into),
                nonce: FinalChainNonce::from_bytes(&u256_to_nonce_bytes(envelope.nonce))?,
                value: envelope.value.into(),
                gas_price: envelope.gas_price.into(),
                gas_limit: envelope.gas.into(),
                data: envelope.data,
                rlp: envelope.rlp,
                kind: FINAL_CHAIN_EXECUTION_TX_KIND_SYSTEM,
                is_system: true,
            })
        })
        .collect()
}

pub(super) fn solidity_no_arg_call(signature: &str) -> Vec<u8> {
    let mut output = [0u8; 32];
    let mut hasher = tiny_keccak::Keccak::v256();
    tiny_keccak::Hasher::update(&mut hasher, signature.as_bytes());
    tiny_keccak::Hasher::finalize(hasher, &mut output);
    output[..4].to_vec()
}

pub(super) fn encode_system_transaction_hashes_rlp(
    hashes: impl Iterator<Item = [u8; 32]>,
) -> Vec<u8> {
    let hashes = hashes.collect::<Vec<_>>();
    let mut stream = rlp::RlpStream::new_list(hashes.len());
    for hash in hashes {
        stream.append(&hash.as_slice());
    }
    stream.out().to_vec()
}

pub(super) fn system_transaction_request_id(
    block_number: FinalChainBlockNumber,
    metadata: &rustaxa_types::PbftBlockMetadata,
    block_gas_limit: FinalChainGas,
    transactions: &[FinalChainEvmTransactionInput],
) -> [u8; 32] {
    use tiny_keccak::{Hasher, Keccak};

    let mut hasher = Keccak::v256();
    hasher.update(b"rustaxa-final-chain-system-transactions");
    hasher.update(&block_number.as_u64().to_be_bytes());
    hasher.update(metadata.author.as_bytes());
    hasher.update(&metadata.timestamp.to_be_bytes());
    hasher.update(&block_gas_limit.as_u64().to_be_bytes());
    for transaction in transactions {
        hasher.update(&u64::from(transaction.position.as_u32()).to_be_bytes());
        hasher.update(&transaction.hash);
        hasher.update(&[transaction.kind]);
    }
    let mut request_id = [0u8; 32];
    hasher.finalize(&mut request_id);
    request_id
}
