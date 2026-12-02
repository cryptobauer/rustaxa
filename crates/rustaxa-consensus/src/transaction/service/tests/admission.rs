use super::*;

#[test]
fn native_admission_owns_mutation_and_public_error_precedence() -> Result<()> {
    let (service, path) = build_service_with_defaults(
        None,
        8,
        GasPricerConfig {
            percentile: 50,
            minimum_price: U256::one(),
            history_blocks: 0,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    let hash = H256::from_low_u64_be(0xa1);
    let entry = TransactionQueueEntry {
        hash,
        sender: H160::from_low_u64_be(0xb1),
        nonce: U256::from(3),
        gas_price: U256::from(4),
        gas: 21_000,
        data_size: 0,
        rlp: vec![0xc0],
        last_block_number: 9,
    };
    let admission_fact = TransactionServiceValidatedAdmissionFact {
        tx_hash: hash,
        transaction_nonce: U256::from(3),
        transaction_cost: U256::from(5),
        gas_limit: 21_000,
        proposal_dag_gas_limit: 30_000,
        insert_non_proposable: false,
    };
    let final_chain_fact = TransactionServiceFinalChainAdmissionFact {
        account_found: true,
        account_nonce: U256::from(3),
        account_balance: U256::from(100),
        finalized_period: None,
    };

    let accepted = service.execute_admission(admission_fact, final_chain_fact, entry.clone())?;
    assert_eq!(
        accepted.insert_status,
        TransactionManagerInsertTransactionStatus::Accepted
    );
    assert_eq!(accepted.inserted_hash, Some(hash));
    assert!(accepted.emit_transaction_added);

    let known = service.execute_public_admission(
        TransactionManagerVerifyTransactionFact {
            tx_hash: hash,
            chain_id: 1,
            expected_chain_id: 2,
            gas_limit: u64::MAX,
            max_gas_limit: 0,
            last_block_number: 0,
            cornus_active: true,
            intrinsic_gas_covered: false,
            signature_valid: false,
            gas_price: U256::zero(),
            minimum_gas_price: U256::one(),
        },
        admission_fact,
        final_chain_fact,
        entry,
    )?;
    assert_eq!(
        known.verification_status,
        TransactionManagerVerifyTransactionStatus::Accepted
    );
    assert_eq!(
        known
            .admission
            .as_ref()
            .expect("known precheck returns admission")
            .insert_status,
        TransactionManagerInsertTransactionStatus::AlreadyKnown
    );
    assert_eq!(
        known
            .admission
            .expect("known precheck returns admission")
            .transaction_status,
        TransactionQueueInsertStatus::Known
    );
    assert_eq!(
        known.public_result.message,
        "Transaction already in transactions pool"
    );

    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn native_admission_counts_overflow_removals_and_records_drop_window() -> Result<()> {
    let (service, path) = build_service_with_defaults(
        None,
        1,
        GasPricerConfig {
            percentile: 50,
            minimum_price: U256::one(),
            history_blocks: 0,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    assert!(!service.queue_transactions_dropped()?);

    for identity in 1_u64..=3 {
        let hash = H256::from_low_u64_be(identity);
        let report = service.execute_admission(
            TransactionServiceValidatedAdmissionFact {
                tx_hash: hash,
                transaction_nonce: U256::zero(),
                transaction_cost: U256::one(),
                gas_limit: 21_000,
                proposal_dag_gas_limit: 30_000,
                insert_non_proposable: false,
            },
            TransactionServiceFinalChainAdmissionFact {
                account_found: true,
                account_nonce: U256::zero(),
                account_balance: U256::from(100),
                finalized_period: None,
            },
            TransactionQueueEntry {
                hash,
                sender: H160::from_low_u64_be(identity),
                nonce: U256::zero(),
                gas_price: U256::from(identity + 1),
                gas: 21_000,
                data_size: if identity == 2 { 1_025 } else { 0 },
                rlp: vec![0xc0],
                last_block_number: 0,
            },
        )?;
        let expected = if identity == 3 {
            TransactionQueueInsertStatus::Overflow
        } else {
            TransactionQueueInsertStatus::Inserted
        };
        assert_eq!(report.transaction_status, expected);
    }

    assert_eq!(service.queue_size()?, 1);
    assert!(service.queue_transactions_dropped()?);
    assert_eq!(
        service.lock()?.pool_evictions,
        PoolEvictionCounts {
            overflow: 1,
            stale_nonce: 0,
        }
    );

    drop(service);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn public_verification_rejection_does_not_mutate_native_queue() -> Result<()> {
    let (service, path) = build_service_with_defaults(
        None,
        8,
        GasPricerConfig {
            percentile: 50,
            minimum_price: U256::one(),
            history_blocks: 0,
            is_light_node: false,
            blocks_gas_pricer: false,
        },
    )?;
    let hash = H256::from_low_u64_be(0xa2);
    let entry = TransactionQueueEntry {
        hash,
        sender: H160::from_low_u64_be(0xb2),
        nonce: U256::zero(),
        gas_price: U256::one(),
        gas: 21_000,
        data_size: 0,
        rlp: vec![0xc0],
        last_block_number: 0,
    };
    let report = service.execute_public_admission(
        TransactionManagerVerifyTransactionFact {
            tx_hash: hash,
            chain_id: 1,
            expected_chain_id: 2,
            gas_limit: 21_000,
            max_gas_limit: 30_000,
            last_block_number: 0,
            cornus_active: false,
            intrinsic_gas_covered: true,
            signature_valid: true,
            gas_price: U256::one(),
            minimum_gas_price: U256::one(),
        },
        TransactionServiceValidatedAdmissionFact {
            tx_hash: hash,
            transaction_nonce: U256::zero(),
            transaction_cost: U256::one(),
            gas_limit: 21_000,
            proposal_dag_gas_limit: 30_000,
            insert_non_proposable: false,
        },
        TransactionServiceFinalChainAdmissionFact {
            account_found: true,
            account_nonce: U256::zero(),
            account_balance: U256::from(100),
            finalized_period: None,
        },
        entry,
    )?;
    assert_eq!(
        report.verification_status,
        TransactionManagerVerifyTransactionStatus::ChainIdMismatch
    );
    assert!(report.admission.is_none());
    assert_eq!(report.public_result.message, "chain_id mismatch 1 2");
    assert!(!service.is_transaction_known(hash.0)?);

    std::fs::remove_dir_all(path)?;
    Ok(())
}
