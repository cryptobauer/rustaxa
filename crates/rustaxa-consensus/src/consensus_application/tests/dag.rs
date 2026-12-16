use super::super::dag_ingress::{
    plan_dag_verification_gas, resolve_dag_block_transaction_payloads,
};
use super::super::dag_sync_ingress::{SyncMember, SyncPayloads};
use super::*;
use crate::dag_transaction_service::DecodedDagTransaction;

#[test]
fn dag_gas_policy_activates_cornus_at_proposal_period_and_preserves_cap() {
    let policy = DagProposerConfig {
        total_transaction_shards: 1,
        proposal_dag_gas_limit: 700,
        default_dag_gas_limit: 1_000,
        default_pbft_gas_limit: 10_000,
        cornus_activation_period: 42,
        cornus_dag_gas_limit: 600,
        cornus_pbft_gas_limit: 6_000,
    };

    assert_eq!(policy.gas_limits(41), (1_000, 10_000));
    assert_eq!(policy.proposal_weight_limit(41), 700);
    assert_eq!(policy.gas_limits(42), (600, 6_000));
    assert_eq!(policy.proposal_weight_limit(42), 600);
    assert_eq!(policy.gas_limits(43), (600, 6_000));
}

#[test]
fn dag_verification_gas_uses_declared_weight_below_estimation_limit() {
    let (direct_rlp, _) = signed_public_transaction_with_gas(71_676);
    let direct_attachment = DecodedDagTransaction::decode(&direct_rlp).unwrap();
    let direct_hash = direct_attachment.hash();
    let (estimated_rlp, _) = signed_public_transaction_with_gas(200_001);
    let estimated = LegacyTransactionEnvelope::decode(&estimated_rlp).unwrap();
    let payloads = vec![
        DagAddBlockTransactionPayload {
            hash: direct_hash,
            transaction_rlp: direct_rlp,
        },
        DagAddBlockTransactionPayload {
            hash: estimated.hash,
            transaction_rlp: estimated_rlp.clone(),
        },
    ];

    let supplied = std::collections::HashMap::from([(direct_hash, direct_attachment)]);
    let plan = plan_dag_verification_gas(&payloads, &supplied, |_, bytes| {
        DecodedDagTransaction::decode(bytes).map(std::borrow::Cow::Owned)
    })
    .unwrap();
    assert_eq!(plan.direct_gas, 71_676);
    assert_eq!(plan.estimate_requests.len(), 1);
    assert_eq!(plan.estimate_requests[0].hash, estimated.hash.0);
    assert_eq!(plan.estimate_requests[0].transaction_rlp, estimated_rlp);
    assert!(matches!(
        plan.decoded_transactions[0],
        std::borrow::Cow::Borrowed(_)
    ));
    assert!(matches!(
        plan.decoded_transactions[1],
        std::borrow::Cow::Owned(_)
    ));
    for (decoded, payload) in plan.decoded_transactions.iter().zip(&payloads) {
        assert_eq!(decoded.hash(), payload.hash);
        assert_eq!(
            decoded.transaction_rlp(),
            payload.transaction_rlp.as_slice()
        );
    }
}

#[test]
fn dag_verification_gas_decodes_different_bytes_at_the_same_hash() {
    let (attached_rlp, _) = signed_public_transaction_with_gas(71_676);
    let attachment = DecodedDagTransaction::decode(&attached_rlp).unwrap();
    let hash = attachment.hash();
    let supplied = std::collections::HashMap::from([(hash, attachment)]);
    let payload = DagAddBlockTransactionPayload {
        hash,
        transaction_rlp: vec![0xc0],
    };

    let error = plan_dag_verification_gas(&[payload], &supplied, |_, bytes| {
        DecodedDagTransaction::decode(bytes).map(std::borrow::Cow::Owned)
    })
    .err()
    .expect("different payload bytes must be decoded");
    assert_eq!(
        error.to_string(),
        "DAG_BLOCK_INGRESS_GAS_TRANSACTION_DECODE"
    );
}

#[test]
fn dag_native_transaction_lookup_reuses_only_exact_verified_bytes() -> Result<()> {
    let path = temp_path("dag_native_transaction_lookup");
    let (bytes, sender) = signed_public_transaction_with_gas(71_676);
    let mut config = bootstrap(path.clone());
    config.consensus.pbft.network_identity.chain_id = 2_999;
    config.final_chain.genesis_accounts.push(GenesisAccount {
        address: sender,
        balance: rustaxa_types::FinalChainAccountBalance::new_account(U256::from(1_000_000)),
    });
    let root = config.bootstrap()?;
    let admitted = root
        .ingress
        .submit_packet_member_at_head(&bytes, &mut None)?;
    assert!(admitted.accepted && admitted.transaction_observed);
    let cache = &root.ingress.transaction_verification_cache;
    let before = cache.stats();
    let cached = cache.lookup(&bytes).context("Admitted envelope missing")?;
    assert_eq!(cached, LegacyTransactionEnvelope::decode(&bytes)?);

    let (other, _) = signed_public_transaction_with_gas(71_677);
    assert!(cache.lookup(&other).is_none());
    let (tx, proof) = crate::transaction::admission::SignedAdmission::decode(other.clone())?;
    root.ingress.admitted_transactions.remember(proof.unwrap());
    let hash = tx.hash;
    let lookup = |key, bytes: &[u8]| root.ingress.verified_dag_envelope(key, bytes);
    assert_eq!(lookup(Some(hash), &other), Some(tx));
    assert!(lookup(None, &other).is_none());
    assert!(lookup(Some(hash), &[0xc0]).is_none());
    assert!(lookup(Some(H256::zero()), &other).is_none());
    for raw in [&bytes, &other] {
        let actual = root.ingress.dag_transaction(None, raw, &mut None)?;
        let expected = DecodedDagTransaction::decode(raw)?;
        assert_eq!(actual.transaction_rlp(), expected.transaction_rlp());
        assert_eq!(actual.hash(), expected.hash());
        assert_eq!(actual.gas(), expected.gas());
    }
    assert!(
        root.ingress
            .dag_transaction(None, &[0xc0], &mut None)
            .is_err()
    );
    let batch = [DecodedDagTransaction::decode(&bytes)?];
    let lookup = |pos, raw: &[u8]| {
        root.ingress
            .native_member(Some(&batch), pos, None, raw, &mut None)
    };
    assert!(matches!(lookup(0, &bytes)?, std::borrow::Cow::Borrowed(_)));
    assert!(matches!(lookup(1, &bytes)?, std::borrow::Cow::Owned(_)));
    assert!(lookup(0, &[0xc0]).is_err());
    let mut malformed = bytes;
    malformed.push(0x80);
    assert!(cache.lookup(&malformed).is_none());
    assert_eq!(cache.stats(), before);
    drop(root);
    let _ = std::fs::remove_dir_all(path);
    Ok(())
}

#[test]
fn resolved_dag_transactions_merge_packet_and_native_views_in_block_order() {
    let first = H256::repeat_byte(1);
    let (attached_rlp, _) = signed_public_transaction_with_gas(71_676);
    let attachment = DecodedDagTransaction::decode(&attached_rlp).unwrap();
    let second = attachment.hash();
    let supplied = std::collections::HashMap::from([(second, attachment)]);
    let native = std::collections::HashMap::from([(first, vec![0x11]), (second, vec![0x22])]);
    let resolved = resolve_dag_block_transaction_payloads(&[second, first], &supplied, &native);
    assert_eq!(
        resolved
            .iter()
            .map(|value| (value.hash, value.transaction_rlp.clone()))
            .collect::<Vec<_>>(),
        vec![(second, attached_rlp), (first, vec![0x11])]
    );
}

#[test]
fn dag_sync_staging_selects_only_each_blocks_referenced_transactions() {
    let (a, _) = signed_public_transaction();
    let (b, _) = signed_public_transaction_with_gas(30_000);
    let tx = LegacyTransactionEnvelope::decode(&a).unwrap();
    let other = LegacyTransactionEnvelope::decode(&b).unwrap();
    let first = tx.hash;
    let second = other.hash;
    let mut payloads = SyncPayloads::new(3);
    let original = tx.rlp.as_ptr();
    let duplicate = tx.clone();
    for member in [tx, duplicate, other] {
        payloads.insert(SyncMember::from_envelope(member));
    }
    for (hash, bytes) in [(first, &a), (second, &b), (first, &a)] {
        let selected = payloads.select(&[hash, hash, H256::zero()]);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[&hash].transaction_rlp(), bytes.as_slice());
    }
    assert!(payloads.can_retain());
    let mut changed = a.clone();
    changed[0] ^= 1;
    assert!(payloads.take_match(0, &changed).is_none());
    assert!(payloads.take_match(0, &b).is_some());
    let member = payloads.take_match(1, &a).unwrap();
    assert_eq!(member.decoded.transaction_rlp().as_ptr(), original);
    assert!(payloads.take_match(0, &a).is_none());
}

#[test]
fn dag_sync_rejects_invalid_unreferenced_transaction_without_queue_mutation() {
    let path = temp_path("consensus_application_dag_sync_invalid_unreferenced");
    let root = bootstrap(path.clone())
        .bootstrap()
        .expect("root bootstraps");
    let (rlp, _) = signed_public_transaction();
    let mut submission = public_submission_request(rlp);
    submission.expected_chain_id += 1;
    let report = root
        .ingest_dag_sync_packet(
            DagSyncIngressRequest {
                transactions: vec![TransactionPacketIngressRequest {
                    submission,
                    peer_id: [7; 64],
                }],
                blocks: Vec::new(),
            },
            &UnusedExecution,
        )
        .expect("typed rejection");
    assert!(!report.accepted);
    assert!(!report.transactions[0].submission.accepted);
    assert_eq!(root.dag_transaction.transaction_queue_size().unwrap(), 0);
    drop(root);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn dag_sync_does_not_publish_valid_unreferenced_transaction() {
    let path = temp_path("consensus_application_dag_sync_valid_unreferenced");
    let root = bootstrap(path.clone())
        .bootstrap()
        .expect("root bootstraps");
    let (rlp, _) = signed_public_transaction();
    let report = root
        .ingest_dag_sync_packet(
            DagSyncIngressRequest {
                transactions: vec![TransactionPacketIngressRequest {
                    submission: public_submission_request(rlp),
                    peer_id: [8; 64],
                }],
                blocks: Vec::new(),
            },
            &UnusedExecution,
        )
        .expect("validation succeeds");
    assert!(report.accepted);
    assert!(report.transactions[0].submission.accepted);
    assert_eq!(root.dag_transaction.transaction_queue_size().unwrap(), 0);
    drop(root);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn dag_packet_trace_stops_at_the_stage_that_returns() {
    use crate::network::service::{
        NETWORK_INGRESS_STATUS_DAG_BLOCK_DISCONNECT, NETWORK_INGRESS_STATUS_DAG_PACKET_MALFORMED,
        NetworkDagBlockIngressContext,
    };
    use rustaxa_types::codec::rlp::{
        dag::encode_signed_dag_block, genesis::encode_default_genesis_vdf,
    };

    #[derive(Default)]
    struct Trace(Vec<(DagIngressStage, Option<DagIngressDecision>)>);

    impl DagIngressTrace for Trace {
        fn start(&mut self, stage: DagIngressStage) -> Option<usize> {
            let index = self.0.len();
            self.0.push((stage, None));
            Some(index)
        }

        fn finish(&mut self, stage: usize, decision: DagIngressDecision) {
            assert!(self.0[stage].1.replace(decision).is_none());
        }
    }

    let path = temp_path("consensus_application_dag_packet_trace");
    let root = bootstrap(path.clone()).bootstrap().unwrap();
    let network = root.network_api();
    let context = NetworkDagBlockIngressContext {
        transactions_dropped: true,
        ..NetworkDagBlockIngressContext::sync_response(6, [7; 64], 1)
    };
    let observe = |packet| {
        let mut trace = Trace::default();
        let report = network.ingest_dag_block_packet_observed(
            context.clone(),
            packet,
            &UnusedExecution,
            &mut Some(&mut trace),
        );
        (report, trace.0)
    };

    let (malformed, stages) = observe(&[0xc0]);
    assert_eq!(
        malformed.unwrap().decision.status,
        NETWORK_INGRESS_STATUS_DAG_PACKET_MALFORMED
    );
    assert_eq!(
        stages,
        [(
            DagIngressStage::PacketDecode,
            Some(DagIngressDecision::Malformed)
        )]
    );

    let (handler_error, stages) = observe(&[0xc2, 0xc0, 0xc0]);
    assert!(handler_error.is_err());
    assert_eq!(
        stages,
        [
            (
                DagIngressStage::PacketDecode,
                Some(DagIngressDecision::Decoded)
            ),
            (
                DagIngressStage::BlockDecode,
                Some(DagIngressDecision::HandlerError)
            ),
        ]
    );

    let block = rustaxa_types::DagBlock {
        pivot: H256::repeat_byte(1),
        level: 1,
        timestamp: 43,
        vdf: encode_default_genesis_vdf(),
        tips: Vec::new(),
        transactions: vec![H256::repeat_byte(2)],
        signature: [0; 65],
        gas_estimation: 21_000,
    };
    let mut packet = RlpStream::new_list(2);
    packet.begin_list(0);
    packet.append_raw(&encode_signed_dag_block(&block), 1);
    let packet = packet.out();
    let (rejected, stages) = observe(&packet);
    let rejected = rejected.unwrap();
    assert_eq!(
        rejected.decision.status,
        NETWORK_INGRESS_STATUS_DAG_BLOCK_DISCONNECT
    );
    assert_eq!(
        rejected.admission.unwrap().reject_code,
        crate::dag::DAG_VERIFY_REJECT_MISSING_TRANSACTION,
    );
    assert_eq!(
        stages,
        [
            (
                DagIngressStage::PacketDecode,
                Some(DagIngressDecision::Decoded)
            ),
            (
                DagIngressStage::BlockDecode,
                Some(DagIngressDecision::Decoded)
            ),
            (DagIngressStage::Precheck, Some(DagIngressDecision::Passed)),
            (
                DagIngressStage::TransactionResolution,
                Some(DagIngressDecision::Rejected)
            ),
        ]
    );
    drop(network);
    drop(root);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn dag_sync_effects_follow_wire_order_through_rejection_and_retry() {
    use crate::network::service::{
        NETWORK_EFFECT_KIND_MARK_PEER_KNOWN, NETWORK_INGRESS_STATUS_DAG_BLOCK_REJECTED,
        NETWORK_OBJECT_KIND_TRANSACTION, NetworkDagBlockIngressContext,
    };
    let path = temp_path("dag_sync_effect_order");
    let mut config = bootstrap(path.clone());
    config.consensus.pbft.network_identity.chain_id = 2_999;
    let root = config.bootstrap().unwrap();
    let network = root.network_api();
    let (first, _) = signed_public_transaction();
    let (second, _) = signed_public_transaction_with_gas(30_000);
    let (bad, _) = signed_public_transaction_with_gas(u64::MAX);
    let ingest = |lane, id, members: &[&[u8]]| {
        let mut packet = RlpStream::new_list(4);
        packet.append(&0u64).append(&0u64).begin_list(members.len());
        for member in members {
            packet.append_raw(member, 1);
        }
        packet.begin_list(0);
        network.ingest_dag_sync_packet(
            NetworkDagBlockIngressContext::sync_response(lane, [id as u8; 64], id),
            &packet.out(),
            &UnusedExecution,
            Some(0),
        )
    };
    let check = |lane, id, expected: &[&[u8]]| {
        let batch = network.drain_work(lane, id, true, 10).unwrap();
        assert_eq!(batch.effects.len(), expected.len());
        for (effect, member) in batch.effects.iter().zip(expected) {
            assert_eq!(effect.kind, NETWORK_EFFECT_KIND_MARK_PEER_KNOWN);
            assert_eq!(effect.peer_id, [id as u8; 64]);
            assert_eq!(effect.object_kind, NETWORK_OBJECT_KIND_TRANSACTION);
            assert_eq!(effect.object_hash, rustaxa_types::keccak256(member).0);
        }
    };
    let malformed = [0xc0];
    assert!(ingest(6, 1, &[&first, &malformed]).is_err());
    check(6, 1, &[]);
    let rejected = ingest(5, 2, &[&bad, &second, &second]).unwrap();
    assert_eq!(
        rejected.decision.status,
        NETWORK_INGRESS_STATUS_DAG_BLOCK_REJECTED
    );
    assert_eq!(rejected.transactions.len(), 1);
    check(5, 2, &[&bad, &second, &second]);
    let error = ingest(6, 3, &[&bad, &first, &malformed]).err().unwrap();
    assert!(
        error
            .to_string()
            .contains("NETWORK_DAG_SYNC_TRANSACTION_DECODE")
    );
    check(6, 3, &[&bad, &first]);
    let mixed = ingest(5, 5, &[&first, &bad, &second, &first]).unwrap();
    assert_eq!(mixed.transactions.len(), 2);
    assert!(mixed.transactions[0].submission.accepted);
    assert!(!mixed.transactions[1].submission.accepted);
    assert_eq!(mixed.transactions[0].transaction_rlp, first);
    assert_eq!(mixed.transactions[1].transaction_rlp, bad);
    check(5, 5, &[&first, &bad, &second, &first]);
    let retry = ingest(6, 4, &[&second, &first, &second]).unwrap();
    assert_eq!(retry.transactions.len(), 3);
    assert!(retry.transactions.iter().all(|tx| tx.submission.accepted));
    check(6, 4, &[&second, &first, &second]);
    assert_eq!(root.dag_transaction.transaction_queue_size().unwrap(), 0);
    drop(network);
    drop(root);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn dag_sync_rechecks_policy_after_exact_cache_hit() -> Result<()> {
    let path = temp_path("dag_sync_lookup");
    let mut config = bootstrap(path.clone());
    config.consensus.pbft.network_identity.chain_id = 2_999;
    let root = config.bootstrap()?;
    let (bytes, _) = signed_public_transaction();
    let error = root
        .ingress
        .submit_packet_member_at_head(&bytes, &mut Some(1))
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "PUBLIC_TRANSACTION_ACCOUNT_FACTS_HEAD_MISMATCH"
    );
    let cache = &root.ingress.transaction_verification_cache;
    let before = cache.stats();
    let tx = cache.lookup(&bytes).context("missing verified envelope")?;
    assert!(!root.dag_transaction.transaction_is_known(tx.hash.0)?);
    for (limit, accepted) in [(21_000, true), (20_999, false), (21_000, true)] {
        let mut submission = public_submission_request(bytes.clone());
        submission.maximum_gas_limit = limit;
        let report = root.ingest_dag_sync_packet(
            DagSyncIngressRequest {
                transactions: vec![TransactionPacketIngressRequest {
                    submission,
                    peer_id: [7; 64],
                }],
                blocks: Vec::new(),
            },
            &UnusedExecution,
        )?;
        assert_eq!(report.accepted, accepted);
        assert_eq!(
            report.transactions[0].submission.verification_status,
            if accepted {
                TransactionManagerVerifyTransactionStatus::Accepted
            } else {
                TransactionManagerVerifyTransactionStatus::InvalidGas
            }
        );
        assert_eq!(report.transactions[0].submission.transaction_hash, tx.hash);
    }
    assert_eq!(cache.stats(), before);
    assert_eq!(root.dag_transaction.transaction_queue_size()?, 0);
    drop(root);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn dag_sync_retains_only_bounded_verified_members() {
    let (bytes, _) = signed_public_transaction();
    let envelope = LegacyTransactionEnvelope::decode(&bytes).unwrap();
    let retain = |tx| {
        let mut packet = SyncPayloads::new(1);
        packet.insert(SyncMember::from_envelope(tx));
        packet.can_retain()
    };
    let mut unsigned = envelope.clone();
    unsigned.signature_valid = false;
    assert!(!retain(unsigned));
    let mut large = envelope.clone();
    large.rlp.reserve_exact(SyncPayloads::MAX_BUFFERS);
    assert!(!retain(large));
    let mut packet = SyncPayloads::new(SyncPayloads::MAX_MEMBERS);
    assert!(!packet.can_retain());
    for i in 0..=SyncPayloads::MAX_MEMBERS {
        let mut tx = envelope.clone();
        tx.hash = H256::from_low_u64_be(i as u64);
        packet.insert(SyncMember::from_envelope(tx));
        if i + 1 == SyncPayloads::MAX_MEMBERS {
            assert!(packet.can_retain());
        }
    }
    assert!(!packet.can_retain());
}
