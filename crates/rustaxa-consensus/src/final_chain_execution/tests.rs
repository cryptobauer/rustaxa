//! Shared PBFT test setup and behavior checks.

mod evm_report;
mod identity;
mod lifecycle;
mod recovery;
mod rewards;
mod session;
mod system_transactions;

use super::*;
use k256::ecdsa::signature::hazmat::PrehashSigner;

use crate::concrete_state_projection::encode_concrete_execution_result;

use crate::concrete_state_projection::{
    FinalChainConcreteIdentity, FinalChainConcreteStateProjection,
    FinalChainConcreteTransactionEffect, concrete_storage_catalog_hash,
    encode_concrete_state_projection,
};

use ethereum_types::H256;

use k256::ecdsa::SigningKey;

use rlp::RlpStream;

fn request_with_transactions(
    transactions: Vec<FinalizationTransaction>,
    mode: u8,
) -> FinalChainExecutionRequest {
    FinalChainExecutionRequest {
        pbft_block_rlp: invalid_pbft_rlp(),
        transactions,
        finalized_dag_blocks: Vec::new(),
        blocks_per_year: 0,
        cert_votes: Vec::new(),
        block_gas_limit: 1_000_000.into(),
        mode,
    }
}

fn valid_request(
    transactions: Vec<FinalizationTransaction>,
    mode: u8,
) -> FinalChainExecutionRequest {
    let mut request = request_with_transactions(transactions, mode);
    request.pbft_block_rlp = signed_pbft_block_rlp(7);
    request
}

fn transaction(
    hash_byte: u8,
    receiver: Option<[u8; 20]>,
    data: Vec<u8>,
) -> FinalizationTransaction {
    FinalizationTransaction {
        hash: [hash_byte; 32],
        sender: [1; 20],
        receiver,
        nonce: FinalChainNonce::zero(),
        value: U256::zero().into(),
        gas_price: U256::zero().into(),
        gas_limit: 21_000.into(),
        data,
        rlp: vec![hash_byte],
    }
}

fn evm_result(
    tx: &FinalChainEvmTransactionInput,
    status: u8,
    gas_used: u64,
    cumulative_gas_used: u64,
    receipt_rlp: Vec<u8>,
) -> FinalChainEvmTransactionResult {
    FinalChainEvmTransactionResult {
        position: tx.position,
        hash: tx.hash,
        status,
        gas_used: gas_used.into(),
        cumulative_gas_used: cumulative_gas_used.into(),
        receipt_rlp,
        logs: vec![FinalChainEvmLog {
            address: [0x44; 20],
            topics: vec![FinalChainEvmLogTopic { topic: [0x55; 32] }],
            data: vec![0x66],
        }],
        new_contract_address: None,
        output: Vec::new(),
        code_error: String::new(),
        consensus_error: String::new(),
    }
}

fn evm_result_with_encoded_receipt(
    tx: &FinalChainEvmTransactionInput,
    status: u8,
    gas_used: u64,
    cumulative_gas_used: u64,
) -> FinalChainEvmTransactionResult {
    let mut result = evm_result(tx, status, gas_used, cumulative_gas_used, Vec::new());
    result.receipt_rlp = encode_external_evm_receipt(&result);
    result
}

fn concrete_projection_for_report(
    request: &FinalChainEvmExecutionRequest,
    report: &FinalChainEvmExecutionReport,
    projected_results: &[FinalChainEvmTransactionResult],
    post_rewards_state_root: [u8; 32],
) -> Vec<u8> {
    let marker = decode_concrete_execution_marker(&request.concrete_marker_rlp).unwrap();
    let storage = Vec::new();
    encode_concrete_state_projection(&FinalChainConcreteStateProjection {
        version: Default::default(),
        identity: marker.identity,
        generation: marker.generation,
        plan_hash: marker.plan_hash,
        prior_state: marker.prior_state,
        post_transaction_state: FinalChainConcreteState {
            period: request.period.as_u64(),
            root: report.post_transaction_state_root,
        },
        post_rewards_state: FinalChainConcreteState {
            period: request.period.as_u64(),
            root: post_rewards_state_root,
        },
        transaction_effects: request
            .transactions
            .iter()
            .zip(projected_results)
            .enumerate()
            .map(
                |(index, (transaction, result))| FinalChainConcreteTransactionEffect {
                    index: index as u64,
                    transaction_rlp: transaction.rlp.clone(),
                    execution_result_rlp: encode_concrete_execution_result(result),
                    intermediate_state: FinalChainConcreteState {
                        period: request.period.as_u64(),
                        root: report.post_transaction_state_root,
                    },
                    accounts: Vec::new(),
                    storage: Vec::new(),
                    invocations: Vec::new(),
                },
            )
            .collect(),
        accounts: Vec::new(),
        storage,
        invocations: Vec::new(),
        rewards_input: Vec::new(),
        catalog_hash: concrete_storage_catalog_hash(&[]),
    })
}

fn concrete_evm_report_identity(
    request: &FinalChainEvmExecutionRequest,
) -> FinalChainEvmExecutionReport {
    FinalChainEvmExecutionReport {
        request_id: request.request_id,
        state_api_epoch: request.state_api_epoch,
        prior_state: request.prior_state,
        concrete_marker_rlp: request.concrete_marker_rlp.clone(),
        concrete_plan_hash: request.concrete_plan_hash,
        transactions_hash: request.transactions_hash,
        rewards_hash: request.rewards_hash,
        ..Default::default()
    }
}

fn provide_system_transactions(
    session: &mut FinalChainExecutionSession,
    transactions: Vec<Vec<u8>>,
) -> FinalChainExecutionStep {
    let request = final_chain_execution_session_next(session);
    assert_eq!(
        request.action,
        FINAL_CHAIN_EXECUTION_ACTION_PROVIDE_SYSTEM_TRANSACTIONS
    );
    let step = final_chain_execution_session_report_system_transactions(
        session,
        FinalChainSystemTransactionReport {
            request_id: request.system_transaction_request.request_id,
            period: request.period,
            transactions,
        },
    );
    if step.action == FINAL_CHAIN_EXECUTION_ACTION_EXECUTE_EXTERNAL_EVM {
        let mut bound = final_chain_execution_session_bind_external_evm_prior_state(
            session,
            test_prior_state(),
        )
        .unwrap();
        let marker = FinalChainConcreteExecutionMarker {
            identity: FinalChainConcreteIdentity {
                policy_version: 1,
                database_id: [0x31; 32],
                chain_id: [0x32; 32],
            },
            generation: 1,
            plan_hash: [0x33; 32],
            period: bound.period.as_u64(),
            prior_state: FinalChainConcreteState {
                period: bound.prior_state.period.as_u64(),
                root: bound.prior_state.state_root,
            },
            transactions_hash: [0x34; 32],
            rewards_hash: [0x35; 32],
        };
        bound.concrete_marker_rlp = encode_concrete_execution_marker(&marker);
        bound.concrete_plan_hash = marker.plan_hash;
        bound.transactions_hash = marker.transactions_hash;
        bound.rewards_hash = marker.rewards_hash;
        session.evm_request = Some(bound);
        final_chain_execution_session_next(session)
    } else {
        step
    }
}

fn test_prior_state() -> FinalChainExternalEvmCommittedStateDescriptor {
    FinalChainExternalEvmCommittedStateDescriptor {
        period: 6.into(),
        state_root: [0x99; 32],
    }
}

fn system_transaction_rlp(nonce: u64) -> Vec<u8> {
    let mut stream = RlpStream::new_list(9);
    stream.append(&U256::from(nonce));
    stream.append(&U256::zero());
    stream.append(&0u64);
    let receiver = [0u8; 20];
    stream.append(&receiver.as_slice());
    stream.append(&U256::zero());
    stream.append(&Vec::<u8>::new());
    stream.append(&U256::from(1u64));
    stream.append(&U256::zero());
    stream.append(&U256::zero());
    stream.out().to_vec()
}

fn system_transaction_plan_fact() -> FinalChainSystemTransactionPlanFact {
    FinalChainSystemTransactionPlanFact {
        request_id: [0x42; 32],
        period: 9.into(),
        is_pillar_block_period: true,
        bridge_contract_address: [0x77; 20],
        bridge_contract_found: true,
        bridge_contract_has_code: true,
        should_finalize_epoch: true,
        system_account_nonce: FinalChainNonce::from_u64(4),
        block_gas_limit: 1_000_000.into(),
    }
}

fn external_evm_state_commit_session() -> (
    FinalChainExecutionSession,
    FinalChainExternalEvmCommitPlan,
    FinalChainExternalEvmPublicationPlan,
) {
    let mut session = create_final_chain_execution_session(valid_request(
        Vec::new(),
        FINAL_CHAIN_EXECUTION_MODE_NATIVE_ONLY,
    ));
    let identity = FinalChainConcreteIdentity {
        policy_version: 1,
        database_id: [0x61; 32],
        chain_id: [0x62; 32],
    };
    let marker = FinalChainConcreteExecutionMarker {
        identity,
        generation: 4,
        plan_hash: [0x63; 32],
        period: 7,
        prior_state: FinalChainConcreteState {
            period: 6,
            root: test_prior_state().state_root,
        },
        transactions_hash: [0x64; 32],
        rewards_hash: [0x65; 32],
    };
    let concrete_marker_rlp = encode_concrete_execution_marker(&marker);
    let concrete_projection_rlp = Vec::new();
    let concrete_projection_hash = concrete_state_bytes_digest(&concrete_projection_rlp);
    let concrete_provenance_rlp =
        encode_concrete_state_provenance(&FinalChainConcreteStateProvenance {
            identity,
            generation: marker.generation,
            plan_hash: marker.plan_hash,
            committed_state: FinalChainConcreteState {
                period: 7,
                root: [0x33; 32],
            },
            transactions_hash: marker.transactions_hash,
            rewards_hash: marker.rewards_hash,
            projection_hash: concrete_projection_hash,
            catalog_hash: [0x66; 32],
        });
    let commit_plan = FinalChainExternalEvmCommitPlan {
        request_id: [0x11; 32],
        period: 7.into(),
        prior_state: test_prior_state(),
        post_transaction_state_root: [0x22; 32],
        post_rewards_state_root: [0x33; 32],
        concrete_marker_rlp: concrete_marker_rlp.clone(),
        concrete_projection_rlp: concrete_projection_rlp.clone(),
        concrete_projection_hash,
        concrete_provenance_rlp: concrete_provenance_rlp.clone(),
        error_code: String::new(),
        ..Default::default()
    };
    let publication_plan = FinalChainExternalEvmPublicationPlan {
        request_id: commit_plan.request_id,
        plan_id: [0x44; 32],
        period: 7.into(),
        block_hash: [0x55; 32],
        concrete_marker_rlp,
        concrete_projection_rlp,
        concrete_projection_hash,
        concrete_provenance_rlp,
        error_code: String::new(),
        ..Default::default()
    };
    session.status = FINAL_CHAIN_EXECUTION_STATUS_WAITING_EXTERNAL_EVM_LIFECYCLE;
    session.external_evm_commit_plan = Some(commit_plan.clone());
    session.external_evm_publication_plan = Some(publication_plan.clone());
    (session, commit_plan, publication_plan)
}

fn state_commit_request(
    commit_plan: &FinalChainExternalEvmCommitPlan,
    publication_plan: &FinalChainExternalEvmPublicationPlan,
) -> FinalChainExternalEvmStateCommitRequest {
    FinalChainExternalEvmStateCommitRequest {
        request_id: publication_plan.request_id,
        state_api_epoch: 0,
        plan_id: publication_plan.plan_id,
        period: publication_plan.period,
        prior_state: commit_plan.prior_state,
        post_transaction_state_root: commit_plan.post_transaction_state_root,
        post_rewards_state_root: commit_plan.post_rewards_state_root,
        publication_block_hash: publication_plan.block_hash,
        concrete_marker_rlp: commit_plan.concrete_marker_rlp.clone(),
        concrete_projection_rlp: commit_plan.concrete_projection_rlp.clone(),
        concrete_projection_hash: commit_plan.concrete_projection_hash,
        concrete_provenance_rlp: commit_plan.concrete_provenance_rlp.clone(),
    }
}

fn lifecycle_report(
    commit_plan: &FinalChainExternalEvmCommitPlan,
    publication_plan: &FinalChainExternalEvmPublicationPlan,
    status: u8,
    error_code: String,
) -> FinalChainExternalEvmLifecycleReport {
    FinalChainExternalEvmLifecycleReport {
        request_id: publication_plan.request_id,
        state_api_epoch: 0,
        plan_id: publication_plan.plan_id,
        period: publication_plan.period,
        prior_state: commit_plan.prior_state,
        post_transaction_state_root: commit_plan.post_transaction_state_root,
        post_rewards_state_root: commit_plan.post_rewards_state_root,
        publication_block_hash: publication_plan.block_hash,
        committed_state: match status {
            FINAL_CHAIN_EVM_LIFECYCLE_STATUS_COMMITTED => {
                Some(FinalChainExternalEvmCommittedStateDescriptor {
                    period: publication_plan.period,
                    state_root: commit_plan.post_rewards_state_root,
                })
            }
            FINAL_CHAIN_EVM_LIFECYCLE_STATUS_DISCARDED => Some(commit_plan.prior_state),
            _ => None,
        },
        status,
        error_code,
    }
}

fn signed_pbft_block_rlp(period: u64) -> Vec<u8> {
    let signing_key = SigningKey::from_slice(&[9u8; 32]).unwrap();
    let timestamp = 1234u64;
    let mut unsigned_stream = RlpStream::new_list(7);
    append_pbft_block_fields(&mut unsigned_stream, period, timestamp);
    let message_hash = keccak256(&unsigned_stream.out());
    let (signature, recovery_id) = signing_key.sign_prehash(message_hash.as_bytes()).unwrap();
    let mut signature_bytes = signature.to_bytes().to_vec();
    signature_bytes.push(recovery_id.to_byte());

    let mut signed_stream = RlpStream::new_list(8);
    append_pbft_block_fields(&mut signed_stream, period, timestamp);
    signed_stream.append(&signature_bytes);
    signed_stream.out().to_vec()
}

fn invalid_pbft_rlp() -> Vec<u8> {
    vec![0xc0]
}

fn append_pbft_block_fields(stream: &mut RlpStream, period: u64, timestamp: u64) {
    stream.append(&H256::from_low_u64_be(10));
    stream.append(&H256::from_low_u64_be(11));
    stream.append(&H256::from_low_u64_be(12));
    stream.append(&H256::from_low_u64_be(13));
    stream.append(&period);
    stream.append(&timestamp);
    stream.begin_list(0);
}

fn keccak256(data: &[u8]) -> H256 {
    use tiny_keccak::{Hasher, Keccak};

    let mut hasher = Keccak::v256();
    hasher.update(data);
    let mut output = [0u8; 32];
    hasher.finalize(&mut output);
    H256::from(output)
}
