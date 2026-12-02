use super::*;

fn verify_transaction_fact(
    input: VerifyTransactionTestInput,
) -> TransactionManagerVerifyTransactionFact {
    let VerifyTransactionTestInput {
        tx_hash,
        chain_id,
        expected_chain_id,
        gas_limit,
        max_gas_limit,
        cornus_active,
        intrinsic_gas_covered,
        signature_valid,
        gas_price,
        minimum_gas_price,
        last_block_number,
    } = input;

    TransactionManagerVerifyTransactionFact {
        tx_hash: H256::from([tx_hash; 32]),
        chain_id,
        expected_chain_id,
        gas_limit,
        max_gas_limit,
        cornus_active,
        intrinsic_gas_covered,
        signature_valid,
        gas_price: U256::from(gas_price),
        minimum_gas_price: U256::from(minimum_gas_price),
        last_block_number,
    }
}

fn validated_insert_fact(input: ValidatedInsertTestInput) -> TransactionManagerValidatedInsertFact {
    let ValidatedInsertTestInput {
        tx_hash,
        transaction_nonce,
        transaction_cost,
        gas_limit,
        propose_dag_gas_limit,
        insert_non_proposable,
        in_non_finalized_cache,
        in_recently_finalized_cache,
        account_found,
        account_nonce,
        account_balance,
    } = input;

    TransactionManagerValidatedInsertFact {
        tx_hash: H256::from([tx_hash; 32]),
        transaction_nonce: U256::from(transaction_nonce),
        transaction_cost: U256::from(transaction_cost),
        gas_limit,
        propose_dag_gas_limit,
        insert_non_proposable,
        in_non_finalized_cache,
        in_recently_finalized_cache,
        account_found,
        account_nonce: U256::from(account_nonce),
        account_balance: U256::from(account_balance),
    }
}

fn insert_transaction_fact(
    tx_hash: u8,
    hash_known: bool,
    queue_status: TransactionQueueInsertStatus,
    has_finalized_period: bool,
    finalized_period: u64,
) -> TransactionManagerInsertTransactionFact {
    TransactionManagerInsertTransactionFact {
        tx_hash: H256::from([tx_hash; 32]),
        hash_known,
        queue_status,
        has_finalized_period,
        finalized_period,
    }
}

struct VerifyTransactionTestInput {
    tx_hash: u8,
    chain_id: u64,
    expected_chain_id: u64,
    gas_limit: u64,
    max_gas_limit: u64,
    cornus_active: bool,
    intrinsic_gas_covered: bool,
    signature_valid: bool,
    gas_price: u64,
    minimum_gas_price: u64,
    last_block_number: u64,
}

#[test]
fn verify_transaction_plan_applies_chain_id_and_gas_gate() {
    assert_eq!(
        plan_verify_transaction(verify_transaction_fact(VerifyTransactionTestInput {
            tx_hash: 1,
            chain_id: 1,
            expected_chain_id: 1,
            gas_limit: 21_000,
            max_gas_limit: 100_000,
            cornus_active: false,
            intrinsic_gas_covered: true,
            signature_valid: true,
            gas_price: 1,
            minimum_gas_price: 1,
            last_block_number: 0
        },))
        .unwrap()
        .status,
        TransactionManagerVerifyTransactionStatus::Accepted
    );

    assert_eq!(
        plan_verify_transaction(verify_transaction_fact(VerifyTransactionTestInput {
            tx_hash: 1,
            chain_id: 2,
            expected_chain_id: 1,
            gas_limit: 21_000,
            max_gas_limit: 100_000,
            cornus_active: false,
            intrinsic_gas_covered: true,
            signature_valid: true,
            gas_price: 1,
            minimum_gas_price: 1,
            last_block_number: 0
        },))
        .unwrap()
        .status,
        TransactionManagerVerifyTransactionStatus::ChainIdMismatch
    );
}

#[test]
fn verify_transaction_plan_enforces_intrinsic_and_signature_gates() {
    assert_eq!(
        plan_verify_transaction(verify_transaction_fact(VerifyTransactionTestInput {
            tx_hash: 1,
            chain_id: 1,
            expected_chain_id: 1,
            gas_limit: 21_000,
            max_gas_limit: 100_000,
            cornus_active: true,
            intrinsic_gas_covered: false,
            signature_valid: true,
            gas_price: 1,
            minimum_gas_price: 1,
            last_block_number: 0
        },))
        .unwrap()
        .status,
        TransactionManagerVerifyTransactionStatus::IntrinsicGasNotCovered
    );

    assert_eq!(
        plan_verify_transaction(verify_transaction_fact(VerifyTransactionTestInput {
            tx_hash: 1,
            chain_id: 1,
            expected_chain_id: 1,
            gas_limit: 21_000,
            max_gas_limit: 100_000,
            cornus_active: false,
            intrinsic_gas_covered: true,
            signature_valid: false,
            gas_price: 1,
            minimum_gas_price: 1,
            last_block_number: 0
        },))
        .unwrap()
        .status,
        TransactionManagerVerifyTransactionStatus::InvalidSignature
    );
}

#[test]
fn verify_transaction_plan_enforces_minimum_gas_price() {
    assert_eq!(
        plan_verify_transaction(verify_transaction_fact(VerifyTransactionTestInput {
            tx_hash: 1,
            chain_id: 1,
            expected_chain_id: 1,
            gas_limit: 21_000,
            max_gas_limit: 100_000,
            cornus_active: false,
            intrinsic_gas_covered: true,
            signature_valid: true,
            gas_price: 4,
            minimum_gas_price: 8,
            last_block_number: 0
        },))
        .unwrap()
        .status,
        TransactionManagerVerifyTransactionStatus::GasPriceTooLow
    );
}

struct ValidatedInsertTestInput {
    tx_hash: u8,
    transaction_nonce: u64,
    transaction_cost: u64,
    gas_limit: u64,
    propose_dag_gas_limit: u64,
    insert_non_proposable: bool,
    in_non_finalized_cache: bool,
    in_recently_finalized_cache: bool,
    account_found: bool,
    account_nonce: u64,
    account_balance: u64,
}

#[test]
fn validated_insert_plan_rejects_live_cache_hits_before_queue_mutation() {
    let plan = plan_validated_insert(validated_insert_fact(ValidatedInsertTestInput {
        tx_hash: 1,
        transaction_nonce: 1,
        transaction_cost: 10,
        gas_limit: 21_000,
        propose_dag_gas_limit: 100_000,
        insert_non_proposable: true,
        in_non_finalized_cache: true,
        in_recently_finalized_cache: false,
        account_found: true,
        account_nonce: 0,
        account_balance: 100,
    }))
    .unwrap();

    assert_eq!(plan.status, TransactionQueueInsertStatus::Known);
    assert!(!plan.should_insert_queue);
}

#[test]
fn validated_insert_plan_marks_nonce_balance_and_gas_failures_non_proposable_when_allowed() {
    let nonce_plan = plan_validated_insert(validated_insert_fact(ValidatedInsertTestInput {
        tx_hash: 1,
        transaction_nonce: 1,
        transaction_cost: 10,
        gas_limit: 21_000,
        propose_dag_gas_limit: 100_000,
        insert_non_proposable: true,
        in_non_finalized_cache: false,
        in_recently_finalized_cache: false,
        account_found: true,
        account_nonce: 2,
        account_balance: 100,
    }))
    .unwrap();
    assert!(nonce_plan.should_insert_queue);
    assert!(!nonce_plan.queue_proposable);
    assert!(!nonce_plan.emit_transaction_added);

    let balance_plan = plan_validated_insert(validated_insert_fact(ValidatedInsertTestInput {
        tx_hash: 2,
        transaction_nonce: 1,
        transaction_cost: 200,
        gas_limit: 21_000,
        propose_dag_gas_limit: 100_000,
        insert_non_proposable: true,
        in_non_finalized_cache: false,
        in_recently_finalized_cache: false,
        account_found: true,
        account_nonce: 0,
        account_balance: 100,
    }))
    .unwrap();
    assert!(balance_plan.should_insert_queue);
    assert!(!balance_plan.queue_proposable);

    let gas_plan = plan_validated_insert(validated_insert_fact(ValidatedInsertTestInput {
        tx_hash: 3,
        transaction_nonce: 1,
        transaction_cost: 10,
        gas_limit: 200_000,
        propose_dag_gas_limit: 100_000,
        insert_non_proposable: true,
        in_non_finalized_cache: false,
        in_recently_finalized_cache: false,
        account_found: true,
        account_nonce: 0,
        account_balance: 100,
    }))
    .unwrap();
    assert!(gas_plan.should_insert_queue);
    assert!(!gas_plan.queue_proposable);
}

#[test]
fn validated_insert_plan_returns_known_for_non_proposable_facts_when_not_allowed() {
    let plan = plan_validated_insert(validated_insert_fact(ValidatedInsertTestInput {
        tx_hash: 1,
        transaction_nonce: 1,
        transaction_cost: 10,
        gas_limit: 21_000,
        propose_dag_gas_limit: 100_000,
        insert_non_proposable: false,
        in_non_finalized_cache: false,
        in_recently_finalized_cache: false,
        account_found: false,
        account_nonce: 0,
        account_balance: 0,
    }))
    .unwrap();

    assert_eq!(plan.status, TransactionQueueInsertStatus::Known);
    assert!(!plan.should_insert_queue);
}

#[test]
fn validated_insert_plan_accepts_proposable_transactions() {
    let plan = plan_validated_insert(validated_insert_fact(ValidatedInsertTestInput {
        tx_hash: 1,
        transaction_nonce: 1,
        transaction_cost: 10,
        gas_limit: 21_000,
        propose_dag_gas_limit: 100_000,
        insert_non_proposable: false,
        in_non_finalized_cache: false,
        in_recently_finalized_cache: false,
        account_found: true,
        account_nonce: 0,
        account_balance: 100,
    }))
    .unwrap();

    assert_eq!(plan.status, TransactionQueueInsertStatus::Inserted);
    assert!(plan.should_insert_queue);
    assert!(plan.queue_proposable);
    assert!(plan.emit_transaction_added);
}

#[test]
fn insert_transaction_plan_prefers_known_hash_fast_path() {
    assert_eq!(
        plan_insert_transaction(insert_transaction_fact(
            1,
            true,
            TransactionQueueInsertStatus::Inserted,
            false,
            0,
        ))
        .unwrap()
        .status,
        TransactionManagerInsertTransactionStatus::AlreadyKnown
    );
}

#[test]
fn insert_transaction_plan_maps_queue_known_to_finalized_or_reject() {
    assert_eq!(
        plan_insert_transaction(insert_transaction_fact(
            1,
            false,
            TransactionQueueInsertStatus::Known,
            true,
            100,
        ))
        .unwrap(),
        TransactionManagerInsertTransactionOutcome {
            status: TransactionManagerInsertTransactionStatus::AlreadyFinalized,
            finalized_period: Some(100),
        }
    );

    assert_eq!(
        plan_insert_transaction(insert_transaction_fact(
            1,
            false,
            TransactionQueueInsertStatus::Known,
            false,
            0,
        ))
        .unwrap()
        .status,
        TransactionManagerInsertTransactionStatus::CouldNotInsert
    );
}

#[test]
fn insert_transaction_plan_accepts_queue_insert_and_non_proposable_status() {
    assert_eq!(
        plan_insert_transaction(insert_transaction_fact(
            1,
            false,
            TransactionQueueInsertStatus::Inserted,
            false,
            0,
        ))
        .unwrap()
        .status,
        TransactionManagerInsertTransactionStatus::Accepted
    );
    assert_eq!(
        plan_insert_transaction(insert_transaction_fact(
            2,
            false,
            TransactionQueueInsertStatus::InsertedNonProposable,
            false,
            0,
        ))
        .unwrap()
        .status,
        TransactionManagerInsertTransactionStatus::CouldNotInsert
    );
    assert_eq!(
        plan_insert_transaction(insert_transaction_fact(
            3,
            false,
            TransactionQueueInsertStatus::Overflow,
            false,
            0,
        ))
        .unwrap()
        .status,
        TransactionManagerInsertTransactionStatus::CouldNotInsert
    );
}
