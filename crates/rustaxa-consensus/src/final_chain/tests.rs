//! FinalChain storage, execution, and restart cases.

use super::*;
use ethereum_types::{H160, H256, U256};
use k256::ecdsa::SigningKey;
use rlp::{Rlp, RlpStream};
use rustaxa_storage::{Column, Config};
use rustaxa_types::{GenesisValidatorMetadata, RedelegationCorrection};
use std::path::PathBuf;
mod admission_fees;
mod admission_underfunded_senders;
mod aspen_rewards;
mod aspen_supply;
mod assertions;
mod block_indexes;
mod call_failures;
mod call_mutations;
mod call_reads;
mod call_state;
mod chain_setup;
mod claim_all_gas;
mod claim_batches;
mod claim_recovery;
mod claim_rewards;
mod commission_failures;
mod commission_frequency;
mod commission_ownership;
mod commission_rewards;
mod contract_errors;
mod contract_inputs;
mod delegation_limits;
mod delegation_pages;
mod delegation_principal;
mod delegation_snapshots;
mod delegation_value;
mod eligibility_limits;
mod eligibility_queries;
mod genesis;
mod pbft_commitments;
mod publication;
mod redelegation_fork;
mod redelegation_history;
mod redelegation_limits;
mod registration_claims;
mod registration_metadata;
mod registration_proofs;
mod registration_rollback;
mod registration_stake;
mod registration_state;
mod reward_pool;
mod rewards_distribution;
mod rewards_rejection;
mod slashing_calls;
mod slashing_data;
mod slashing_expiry;
mod slashing_proofs;
mod snapshot;
mod snapshot_data;
mod undelegation_native_pages;
mod undelegation_nodes;
mod undelegation_page_order;
mod undelegation_preflight;
mod undelegation_requests;
mod undelegation_rollback;
mod undelegation_v1;
mod undelegation_v2_cancel;
mod validator_page_gas;
mod validator_page_queries;
mod validator_row_encoding;
mod validator_row_recovery;
mod validator_updates;
use assertions::{
    assert_dpos_amount_log, assert_single_delegation, balance_of, bloom_query_for_value,
    delegation_page_entries, expected_native_contract_tx_gas, receipt_fields, receipt_logs,
    validator_page_addresses,
};
use chain_setup::{
    TestTransactionInput, address_from_signing_key, dpos_call_request, genesis_account,
    genesis_validator, genesis_validator_with_metadata, header_data_rlp, keccak256,
    legacy_vrf_sortition_rlp, new_final_chain, new_final_chain_with_dpos,
    new_final_chain_with_dpos_boundary, register_validator_proof, signed_legacy_pbft_vote,
    signed_pbft_block, temp_db_path, test_transaction, undelegation_loaded_node_chain,
    write_period_data,
};
use contract_inputs::{
    abi_bytes_tail, assert_abi_string_tail, cancel_undelegate_input, cancel_undelegate_v2_input,
    claim_all_rewards_batch_input, claim_all_rewards_input, claim_commission_rewards_input,
    claim_rewards_input, confirm_undelegate_input, confirm_undelegate_v2_input, delegate_input,
    dpos_eligibility_address_input, get_delegations_input, get_total_delegation_input,
    get_undelegation_v2_input, get_undelegations_input, get_undelegations_v2_input,
    get_validator_input, get_validators_for_input, get_validators_input, redelegate_input,
    register_validator_input, register_validator_input_with_metadata_bytes,
    register_validator_input_with_raw_vrf, set_commission_input, set_validator_info_input,
    static_dpos_page_address, static_dpos_page_header, undelegate_input, undelegate_v2_input,
};
use slashing_data::{
    assert_finalize_block_executes_slashing, assert_finalize_block_executes_slashing_for_stage,
    commit_double_voting_proof_input,
    finalize_block_does_not_charge_value_on_invalid_slashing_proof_and_preserves_state_for_stage,
    finalize_block_does_not_double_charge_duplicate_slashing_proof_value_for_stage,
    get_jail_block_input, get_jailed_validators_input, slashing_call_request,
};
use snapshot_data::{
    encode_legacy_dpos_snapshot_before_delegation_ledger,
    encode_legacy_dpos_snapshot_before_reward_graph,
    encode_legacy_dpos_snapshot_with_delegation_ledger,
    encode_legacy_dpos_snapshot_with_undelegations,
    encode_legacy_dpos_snapshot_without_undelegations, encode_pre_counter_schema24_golden,
    replace_migrated_zero_snapshot_field, sample_dpos_snapshot_with_undelegations, shape_catalog,
    shape_fixture, stored_amount, stored_amount_bytes,
};
include!("slashing_hard_error_tests.rs");
