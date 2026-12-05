//! Checks proposal tips, storage facts, block signing and add-block effects.

use super::*;
use k256::ecdsa::signature::hazmat::PrehashSigner;

#[test]
fn dag_proposer_tip_selection_skips_missing_and_prefers_unique_higher_levels() {
    let candidates = vec![
        DagProposerTipCandidate {
            hash: h(1),
            found: true,
            sender: [0xA1; 20],
            level: 1,
            gas_estimation: 100,
        },
        DagProposerTipCandidate {
            hash: h(2),
            found: false,
            sender: [0; 20],
            level: 0,
            gas_estimation: 0,
        },
        DagProposerTipCandidate {
            hash: h(3),
            found: true,
            sender: [0xB1; 20],
            level: 2,
            gas_estimation: 100,
        },
        DagProposerTipCandidate {
            hash: h(4),
            found: true,
            sender: [0xB1; 20],
            level: 3,
            gas_estimation: 100,
        },
        DagProposerTipCandidate {
            hash: h(5),
            found: true,
            sender: [0xC1; 20],
            level: 1,
            gas_estimation: 100,
        },
    ];

    let selection = plan_dag_proposer_tip_selection(candidates, 250, 10);

    assert_eq!(selection.skipped_missing, 1);
    assert_eq!(selection.selected, vec![h(1), h(5)]);
}

#[test]
fn dag_proposer_block_plan_keeps_unpruned_frontier_and_wraps_transaction_gas() {
    let plan = plan_dag_proposer_block_construction(DagProposerBlockConstructionInput {
        frontier_tips: vec![
            DagProposerTipCandidate {
                hash: h(1),
                found: false,
                sender: [0; 20],
                level: 0,
                gas_estimation: 0,
            },
            DagProposerTipCandidate {
                hash: h(2),
                found: true,
                sender: [0xA1; 20],
                level: 4,
                gas_estimation: 99,
            },
        ],
        transaction_gas_estimations: vec![u64::MAX, 3],
        pbft_gas_limit: 1_000,
        dag_gas_limit: 100,
        max_tips: 16,
    });

    assert_eq!(plan.selected_tips, vec![h(1), h(2)]);
    assert_eq!(plan.block_gas_estimation, 2);
    assert!(!plan.pruned_tips);
    assert_eq!(plan.skipped_missing_tips, 0);
}

#[test]
fn dag_proposer_block_plan_prunes_with_remaining_pbft_gas() {
    let plan = plan_dag_proposer_block_construction(DagProposerBlockConstructionInput {
        frontier_tips: vec![
            DagProposerTipCandidate {
                hash: h(1),
                found: true,
                sender: [0xA1; 20],
                level: 1,
                gas_estimation: 100,
            },
            DagProposerTipCandidate {
                hash: h(2),
                found: false,
                sender: [0; 20],
                level: 0,
                gas_estimation: 0,
            },
            DagProposerTipCandidate {
                hash: h(3),
                found: true,
                sender: [0xB1; 20],
                level: 5,
                gas_estimation: 400,
            },
            DagProposerTipCandidate {
                hash: h(4),
                found: true,
                sender: [0xC1; 20],
                level: 4,
                gas_estimation: 200,
            },
        ],
        transaction_gas_estimations: vec![600],
        pbft_gas_limit: 1_000,
        dag_gas_limit: 250,
        max_tips: 16,
    });

    assert_eq!(plan.selected_tips, vec![h(3)]);
    assert_eq!(plan.block_gas_estimation, 600);
    assert!(plan.pruned_tips);
    assert_eq!(plan.skipped_missing_tips, 1);
}

#[test]
fn dag_proposer_block_plan_loads_tip_metadata_from_storage() {
    let storage = temp_storage("rustaxa_consensus_dag_proposer_tip_metadata");
    let lower = h(10);
    let higher = h(20);

    storage
        .dag()
        .write(lower, 3, 0, &signed_dag_block_rlp(0x51, 3, 100))
        .expect("write lower tip");
    storage
        .dag()
        .write(higher, 5, 0, &signed_dag_block_rlp(0x52, 5, 100))
        .expect("write higher tip");

    let plan = plan_dag_proposer_block_construction_from_storage(
        &storage,
        DagProposerStorageBlockConstructionInput {
            frontier_tips: vec![lower, higher, h(30)],
            transaction_gas_estimations: vec![7],
            pbft_gas_limit: 1_000,
            dag_gas_limit: 1,
            max_tips: 1,
        },
    )
    .expect("plan");

    assert_eq!(plan.selected_tips, vec![higher]);
    assert_eq!(plan.block_gas_estimation, 7);
    assert!(plan.pruned_tips);
    assert_eq!(plan.skipped_missing_tips, 1);
}

#[test]
fn dag_proposer_tip_selection_loads_tip_metadata_from_storage() {
    let storage = temp_storage("rustaxa_consensus_dag_proposer_tip_selection_storage");
    let lower = h(10);
    let higher = h(20);

    storage
        .dag()
        .write(lower, 3, 0, &signed_dag_block_rlp(0x51, 3, 100))
        .expect("write lower tip");
    storage
        .dag()
        .write(higher, 5, 0, &signed_dag_block_rlp(0x52, 5, 100))
        .expect("write higher tip");

    let plan = plan_dag_proposer_tip_selection_from_storage(
        &storage,
        DagProposerStorageTipSelectionInput {
            frontier_tips: vec![lower, higher, h(30)],
            gas_limit: 150,
            max_tips: 16,
        },
    )
    .expect("plan");

    assert_eq!(plan.selected, vec![higher]);
    assert_eq!(plan.skipped_missing, 1);
}

#[test]
fn dag_proposer_block_intent_returns_signing_hash_and_signed_rlp() {
    let intent = plan_dag_proposer_block_intent(DagProposerBlockIntentInput {
        pivot: h(1),
        level: 9,
        timestamp: 12345,
        vdf_rlp: vdf_payload_rlp(7, vec![1, 2], vec![3, 4]),
        selected_tips: vec![h(2), h(3)],
        transaction_hashes: vec![h(10), h(11)],
        block_gas_estimation: 42_000,
    });
    let signing_key = SigningKey::from_slice(&[0x44; 32]).expect("signing key");
    let (signature, recovery_id) = signing_key
        .sign_prehash(intent.signing_hash.as_bytes())
        .expect("sign intent");
    let mut signature_bytes = signature.to_bytes().to_vec();
    signature_bytes.push(recovery_id.to_byte());

    let signed = finalize_dag_proposer_signed_block_intent(DagProposerSignedBlockIntentInput {
        intent: intent.clone(),
        signature: signature_bytes,
    })
    .expect("signed intent");
    let block = DagBlock::try_from(DagBlockRlp::new(&signed.block_rlp)).expect("decode block");

    assert_eq!(block.pivot, intent.pivot);
    assert_eq!(block.level, intent.level);
    assert_eq!(block.timestamp, intent.timestamp);
    assert_eq!(block.vdf, intent.vdf_rlp);
    assert_eq!(block.tips, intent.selected_tips);
    assert_eq!(block.transactions, intent.transaction_hashes);
    assert_eq!(block.gas_estimation, intent.block_gas_estimation);
    assert_eq!(block.signing_hash(), intent.signing_hash);
    assert_eq!(signed.block_hash, keccak256(&signed.block_rlp));
    assert!(block.recover_sender().is_some());
}

#[test]
fn dag_manager_block_from_rlp_decodes_compact_graph_facts() {
    let block_rlp = dag_block_rlp_with_vdf(vdf_payload_rlp(3, vec![1, 2], vec![3, 4]), &[h(99)]);

    let facts = dag_manager_block_from_rlp(&block_rlp).expect("manager facts");

    assert_eq!(facts.hash, keccak256(&block_rlp));
    assert_eq!(facts.pivot, h(1));
    assert_eq!(facts.level, 7);
    assert_eq!(facts.tips.len(), 0);
    assert_eq!(facts.difficulty, 3);
}

#[test]
fn dag_proposer_block_intent_rejects_invalid_signature_length() {
    let intent = plan_dag_proposer_block_intent(DagProposerBlockIntentInput {
        pivot: h(1),
        level: 9,
        timestamp: 12345,
        vdf_rlp: vdf_payload_rlp(7, vec![1, 2], vec![3, 4]),
        selected_tips: vec![h(2)],
        transaction_hashes: vec![h(10)],
        block_gas_estimation: 42_000,
    });

    let err = finalize_dag_proposer_signed_block_intent(DagProposerSignedBlockIntentInput {
        intent,
        signature: vec![0; 64],
    })
    .unwrap_err();

    assert!(
        err.to_string()
            .contains("DAG_PROPOSER_BLOCK_INTENT_SIGNATURE_LENGTH")
    );
}

#[test]
fn dag_proposer_block_intent_rejects_unrecoverable_signature() {
    let intent = plan_dag_proposer_block_intent(DagProposerBlockIntentInput {
        pivot: h(1),
        level: 9,
        timestamp: 12345,
        vdf_rlp: vdf_payload_rlp(7, vec![1, 2], vec![3, 4]),
        selected_tips: vec![h(2)],
        transaction_hashes: vec![h(10)],
        block_gas_estimation: 42_000,
    });

    let err = finalize_dag_proposer_signed_block_intent(DagProposerSignedBlockIntentInput {
        intent,
        signature: vec![0; 65],
    })
    .unwrap_err();

    assert!(err.to_string().contains("DAG_PROPOSER_SIGNATURE_RECOVERY"));
}

#[test]
fn dag_add_block_effects_accept_duplicate_without_side_effects() {
    let plan = plan_dag_add_block_effects(DagAddBlockEffectInput {
        save: true,
        proposed: true,
        block_exists: true,
        block_level: 7,
        dag_expiry_level: 3,
        references_available: true,
        missing_references: vec![],
    });

    assert!(plan.accepted);
    assert!(plan.duplicate);
    assert!(!plan.persist_block);
    assert!(!plan.add_to_graph);
    assert!(!plan.gossip);
}

#[test]
fn dag_add_block_effects_reject_expired_and_missing_references() {
    let expired = plan_dag_add_block_effects(DagAddBlockEffectInput {
        save: true,
        proposed: false,
        block_exists: false,
        block_level: 2,
        dag_expiry_level: 3,
        references_available: true,
        missing_references: vec![],
    });
    assert!(!expired.accepted);
    assert!(expired.expired);

    let missing = plan_dag_add_block_effects(DagAddBlockEffectInput {
        save: true,
        proposed: false,
        block_exists: false,
        block_level: 4,
        dag_expiry_level: 3,
        references_available: false,
        missing_references: vec![h(10), h(11)],
    });
    assert!(!missing.accepted);
    assert_eq!(missing.missing_references, vec![h(10), h(11)]);
    assert!(!missing.persist_transactions);
}

#[test]
fn dag_add_block_effects_plans_save_and_no_save_paths() {
    let save = plan_dag_add_block_effects(DagAddBlockEffectInput {
        save: true,
        proposed: true,
        block_exists: false,
        block_level: 4,
        dag_expiry_level: 3,
        references_available: true,
        missing_references: vec![],
    });
    assert!(save.persist_transactions);
    assert!(save.persist_block);
    assert!(save.add_to_graph);
    assert!(save.emit_verified);
    assert!(save.gossip);
    assert!(save.proposed);

    let no_save = plan_dag_add_block_effects(DagAddBlockEffectInput {
        save: false,
        proposed: false,
        block_exists: false,
        block_level: 1,
        dag_expiry_level: 3,
        references_available: false,
        missing_references: vec![h(99)],
    });
    assert!(no_save.accepted);
    assert!(!no_save.persist_transactions);
    assert!(!no_save.persist_block);
    assert!(no_save.add_to_graph);
    assert!(!no_save.emit_verified);
    assert!(!no_save.gossip);
}
