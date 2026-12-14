use super::*;
use crate::consensus_application_runtime::{
    DagGasEstimateReport, DagGasEstimateRequest, DagGasEstimateResult, PillarAnchorStateReport,
    PillarAnchorStateRequest,
};
use crate::dag::{
    DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION, DAG_VERIFY_REJECT_INCORRECT_TRANSACTIONS_ESTIMATION,
    DAG_VERIFY_REJECT_MISSING_TIP, dag_persistence_counters_from_storage,
};
use crate::network::service::{
    NETWORK_DAG_REJECTION_ACTION_IGNORE, NETWORK_DAG_REJECTION_ACTION_MALICIOUS,
    NETWORK_DAG_REJECTION_ACTION_NONE, NETWORK_DAG_REJECTION_ACTION_REQUEST_PENDING_DAG,
    NETWORK_EFFECT_KIND_MARK_PEER_KNOWN, NETWORK_INGRESS_STATUS_ACCEPTED,
    NETWORK_INGRESS_STATUS_DAG_BLOCK_IGNORED, NETWORK_INGRESS_STATUS_DAG_BLOCK_MALICIOUS,
    NETWORK_INGRESS_STATUS_DAG_BLOCK_SYNC_REQUESTED, NETWORK_OBJECT_KIND_DAG_BLOCK,
    NETWORK_OBJECT_KIND_TRANSACTION, NetworkDagBlockIngressContext, NetworkDagBlockIngressReport,
};
use crate::sortition::SortitionParams;
use rustaxa_types::{DagBlock, keccak256};
use rustaxa_vdf::{
    prover::CancellationToken,
    sortition::{LegacyVdfSortition, encode_legacy_vdf_sortition, prove_legacy_vdf_sortition},
};
use std::cell::{Cell, RefCell};

#[derive(Default)]
struct CryptoTrace {
    checks: Vec<(DagIngressCryptoStage, bool)>,
    proof_cache_hits: Vec<bool>,
}

impl DagIngressTrace for CryptoTrace {
    fn start(&mut self, _: DagIngressStage) -> Option<usize> {
        None
    }

    fn finish(&mut self, _: usize, _: DagIngressDecision) {}

    fn observe_crypto(
        &mut self,
        stage: DagIngressCryptoStage,
        _: std::time::Instant,
        _: std::time::Duration,
        passed: bool,
    ) {
        self.checks.push((stage, passed));
    }

    fn observe_proof_cache(&mut self, hit: bool) {
        self.proof_cache_hits.push(hit);
    }
}

const TRANSACTION_WEIGHT: u64 = 21_000;
const VOTES: u64 = 100;
const LANE: u32 = 6;

struct GasEstimate {
    gas_used: Cell<u64>,
    requests: RefCell<Vec<DagGasEstimateRequest>>,
}

impl ConsensusExecutionPort for GasEstimate {
    fn load_pillar_anchor_state(
        &self,
        request: &PillarAnchorStateRequest,
    ) -> Result<PillarAnchorStateReport> {
        UnusedExecution.load_pillar_anchor_state(request)
    }

    fn estimate_dag_transaction_gas(
        &self,
        request: &DagGasEstimateRequest,
    ) -> Result<DagGasEstimateReport> {
        self.requests.borrow_mut().push(request.clone());
        Ok(DagGasEstimateReport {
            effect_id: request.effect_id,
            succeeded: true,
            observed_block: 0,
            estimates: request
                .transactions
                .iter()
                .map(|input| DagGasEstimateResult {
                    hash: input.hash,
                    gas_used: self.gas_used.get(),
                    result_rlp: Vec::new(),
                })
                .collect(),
            error_code: String::new(),
        })
    }
}

fn proof(params: SortitionParams, secret: &[u8; 64], block: &DagBlock) -> Vec<u8> {
    let mut vrf_message = RlpStream::new();
    vrf_message.append(&block.level).append(&H256::zero());
    let mut vdf_message = RlpStream::new();
    vdf_message.append(&block.pivot);
    for hash in &block.transactions {
        vdf_message.append(hash);
    }
    let proof = prove_legacy_vdf_sortition(
        params.into(),
        secret,
        &vrf_message.out(),
        &vdf_message.out(),
        VOTES,
        VOTES,
        &CancellationToken::new(),
    )
    .expect("generate fixed DAG proof");
    assert!(proof.ok);
    encode_legacy_vdf_sortition(&LegacyVdfSortition {
        vrf_proof: proof.vrf_proof,
        vdf_proof: proof.vdf_proof,
        vdf_output: proof.vdf_output,
        difficulty: proof.difficulty,
    })
}

fn signed_block(key: &SigningKey, block: &DagBlock) -> Vec<u8> {
    let append_fields = |stream: &mut RlpStream| {
        stream
            .append(&block.pivot)
            .append(&block.level)
            .append(&block.timestamp)
            .append(&block.vdf)
            .append_list(&block.tips)
            .append_list(&block.transactions);
    };
    let mut unsigned = RlpStream::new_list(7);
    append_fields(&mut unsigned);
    unsigned.append(&block.gas_estimation);
    let (signature, recovery) = key
        .sign_prehash(keccak256(&unsigned.out()).as_bytes())
        .expect("sign DAG block");
    let mut signature_bytes = [0; 65];
    signature_bytes[..64].copy_from_slice(&signature.to_bytes());
    signature_bytes[64] = recovery.to_byte();
    let mut signed = RlpStream::new_list(8);
    append_fields(&mut signed);
    signed
        .append(&signature_bytes.as_slice())
        .append(&block.gas_estimation);
    signed.out().to_vec()
}

fn packet(block_rlp: &[u8], transactions: &[&[u8]]) -> Vec<u8> {
    let mut packet = RlpStream::new_list(2);
    packet.begin_list(transactions.len());
    for transaction in transactions {
        packet.append_raw(transaction, 1);
    }
    packet.append_raw(block_rlp, 1);
    packet.out().to_vec()
}

fn peer(id: u8, source: u64) -> NetworkDagBlockIngressContext {
    NetworkDagBlockIngressContext {
        rebroadcast: true,
        ..NetworkDagBlockIngressContext::sync_response(LANE, [id; 64], source)
    }
}

fn assert_rejected(report: NetworkDagBlockIngressReport, status: u8, action: u8, code: u32) {
    assert_eq!(report.decision.status, status);
    assert_eq!(report.decision.queued_effect_count, 0);
    assert_eq!(report.rejection_action, action);
    let admission = report.admission.unwrap();
    assert_eq!(admission.reject_code, code);
    assert!(!admission.accepted);
    assert!(!admission.duplicate);
    assert!(!admission.observe_block);
    assert!(admission.observation.is_none());
    assert!(!admission.gossip_block);
}

fn assert_accepted(
    report: NetworkDagBlockIngressReport,
    expected_rlp: &[u8],
    duplicate: bool,
) -> DagBlockIngressReport {
    assert_eq!(report.decision.status, NETWORK_INGRESS_STATUS_ACCEPTED);
    assert_eq!(report.rejection_action, NETWORK_DAG_REJECTION_ACTION_NONE);
    let admission = report.admission.unwrap();
    assert!(admission.accepted);
    assert_eq!(admission.duplicate, duplicate);
    assert_eq!(admission.reject_code, 0);
    assert_eq!(admission.observe_block, !duplicate);
    assert_eq!(admission.observation.is_some(), !duplicate);
    assert_eq!(admission.gossip_block, !duplicate);
    assert_eq!(admission.block_hash, keccak256(expected_rlp));
    assert_eq!(admission.block_rlp, expected_rlp);
    admission
}

fn assert_peer_marks(
    network: &crate::network::application::ConsensusNetworkApi,
    context: NetworkDagBlockIngressContext,
    expected: &[(u8, H256)],
) -> Result<()> {
    let batch = network.drain_work(LANE, context.source_payload_id, true, 4)?;
    assert_eq!(batch.effects.len(), expected.len());
    assert!(!batch.more_available);
    for (effect, &(kind, hash)) in batch.effects.iter().zip(expected) {
        assert_eq!(effect.kind, NETWORK_EFFECT_KIND_MARK_PEER_KNOWN);
        assert_eq!(effect.peer_id, context.peer_id);
        assert_eq!(effect.source_payload_id, context.source_payload_id);
        assert_eq!(effect.transport_lane, LANE);
        assert_eq!(effect.object_kind, kind);
        assert_eq!(effect.object_hash, hash.0);
        assert!(effect.payload_bytes.is_empty());
    }
    Ok(())
}

#[test]
fn dag_packet_rechecks_dependencies_and_preserves_peer_and_storage_effects() -> Result<()> {
    let path = temp_path("dag-pipeline-peer-and-storage-effects");
    let key = SigningKey::from_slice(&[0x77; 32])?;
    let public_hash = keccak256(&key.verifying_key().to_sec1_point(false).as_bytes()[1..]);
    let signer: [u8; 20] = public_hash.as_bytes()[12..].try_into()?;
    let (vrf_key, vrf_secret) = rustaxa_vdf::vrf::keypair_from_seed(&[0x88; 32])?;
    let mut input = execution_configuration_bootstrap(path.clone());
    input.final_chain.genesis_validators = vec![GenesisValidator {
        address: signer,
        vrf_key,
        total_stake: U256::from(VOTES).to_big_endian().to_vec(),
        delegations: Vec::new(),
        metadata: rustaxa_types::GenesisValidatorMetadata::default(),
    }];
    let genesis = input.consensus.dag_transaction.dag.genesis_hash;
    let params = input.consensus.dag_transaction.sortition.params;
    let root = input.bootstrap()?;
    let network = root.network_api();
    let execution = GasEstimate {
        gas_used: Cell::new(TRANSACTION_WEIGHT),
        requests: RefCell::default(),
    };
    let baseline = dag_persistence_counters_from_storage(&root.storage)?;
    use rustaxa_types::validator_signals::consensus::DAG_ADMISSION;
    let missing_before = DAG_ADMISSION.get(2);
    let fresh_before = DAG_ADMISSION.get(0);
    let duplicate_before = DAG_ADMISSION.get(1);

    let mut parent = DagBlock {
        pivot: genesis,
        level: 1,
        timestamp: 43,
        vdf: Vec::new(),
        tips: Vec::new(),
        transactions: Vec::new(),
        signature: [0; 65],
        gas_estimation: 0,
    };
    parent.vdf = proof(params, &vrf_secret, &parent);
    let parent_rlp = signed_block(&key, &parent);
    let parent_hash = keccak256(&parent_rlp);

    let (transaction, _) = signed_public_transaction_with_gas(200_001);
    let transaction_hash = keccak256(&transaction);
    let mut child = DagBlock {
        pivot: parent_hash,
        level: 2,
        timestamp: 44,
        vdf: Vec::new(),
        tips: Vec::new(),
        transactions: vec![transaction_hash],
        signature: [0; 65],
        gas_estimation: TRANSACTION_WEIGHT,
    };
    child.vdf = proof(params, &vrf_secret, &child);
    let child_rlp = signed_block(&key, &child);
    let child_hash = keccak256(&child_rlp);
    let child_packet = packet(&child_rlp, &[&transaction]);
    let child_peers_marks = [
        (NETWORK_OBJECT_KIND_TRANSACTION, transaction_hash),
        (NETWORK_OBJECT_KIND_DAG_BLOCK, child_hash),
    ];

    let first_peer = peer(7, 1);
    let mut cold = CryptoTrace::default();
    let missing_parent = network.ingest_dag_block_packet_observed(
        first_peer.clone(),
        &child_packet,
        &execution,
        &mut Some(&mut cold),
    )?;
    use DagIngressCryptoStage::{SignatureRecovery, VdfVerification, VrfVerification};
    assert_eq!(
        cold.checks,
        [
            (SignatureRecovery, true),
            (VrfVerification, true),
            (VdfVerification, true)
        ]
    );
    assert_eq!(cold.proof_cache_hits, [false]);
    assert_eq!(
        missing_parent
            .admission
            .as_ref()
            .unwrap()
            .missing_dag_references,
        vec![parent_hash]
    );
    assert_rejected(
        missing_parent,
        NETWORK_INGRESS_STATUS_DAG_BLOCK_SYNC_REQUESTED,
        NETWORK_DAG_REJECTION_ACTION_REQUEST_PENDING_DAG,
        DAG_VERIFY_REJECT_MISSING_TIP,
    );
    assert_peer_marks(&network, first_peer, &[])?;
    let waiting_peer = NetworkDagBlockIngressContext {
        pending_dag_request: true,
        ..peer(7, 2)
    };
    let mut reused = CryptoTrace::default();
    assert_rejected(
        network.ingest_dag_block_packet_observed(
            waiting_peer.clone(),
            &child_packet,
            &execution,
            &mut Some(&mut reused),
        )?,
        NETWORK_INGRESS_STATUS_DAG_BLOCK_IGNORED,
        NETWORK_DAG_REJECTION_ACTION_IGNORE,
        DAG_VERIFY_REJECT_MISSING_TIP,
    );
    assert_eq!(reused.checks, [(SignatureRecovery, true)]);
    assert_eq!(reused.proof_cache_hits, [true]);
    assert_peer_marks(&network, waiting_peer, &[])?;
    assert_eq!(execution.requests.borrow().len(), 2);
    assert_eq!(root.storage.dag().by_hash_rlp_optional(child_hash)?, None);
    assert_eq!(root.storage.transaction().rlp(transaction_hash)?, None);
    assert_eq!(
        dag_persistence_counters_from_storage(&root.storage)?,
        baseline
    );

    assert!(DAG_ADMISSION.get(2) >= missing_before + 2);
    let parent_peer = peer(8, 3);
    assert_accepted(
        network.ingest_dag_block_packet(
            parent_peer.clone(),
            &packet(&parent_rlp, &[]),
            &execution,
        )?,
        &parent_rlp,
        false,
    );
    assert_peer_marks(
        &network,
        parent_peer,
        &[(NETWORK_OBJECT_KIND_DAG_BLOCK, parent_hash)],
    )?;
    let retry_peer = peer(7, 4);
    let admission = assert_accepted(
        network.ingest_dag_block_packet(retry_peer.clone(), &child_packet.clone(), &execution)?,
        &child_rlp,
        false,
    );
    assert_eq!(
        admission.observation.unwrap(),
        DagBlockObservation {
            hash: child_hash.0,
            level: 2,
            author: signer,
            pivot: parent_hash.0,
            tips: Vec::new(),
            omitted_tips: 0,
            transaction_count: 1,
        },
    );
    assert_peer_marks(&network, retry_peer, &child_peers_marks)?;
    assert!(DAG_ADMISSION.get(0) >= fresh_before + 2);
    let counters = dag_persistence_counters_from_storage(&root.storage)?;
    assert_eq!(counters.dag_blocks, baseline.dag_blocks + 2);

    let repeat_peer = peer(9, 5);
    let (unreferenced, _) = signed_public_transaction();
    let unreferenced_hash = keccak256(&unreferenced);
    let repeat_packet = packet(&child_rlp, &[&unreferenced, &transaction, &unreferenced]);
    assert_accepted(
        network.ingest_dag_block_packet(repeat_peer.clone(), &repeat_packet, &execution)?,
        &child_rlp,
        true,
    );
    assert!(DAG_ADMISSION.get(1) > duplicate_before);
    assert_peer_marks(
        &network,
        repeat_peer,
        &[
            (NETWORK_OBJECT_KIND_TRANSACTION, unreferenced_hash),
            (NETWORK_OBJECT_KIND_TRANSACTION, transaction_hash),
            (NETWORK_OBJECT_KIND_TRANSACTION, unreferenced_hash),
            (NETWORK_OBJECT_KIND_DAG_BLOCK, child_hash),
        ],
    )?;

    let native_peer = peer(10, 6);
    assert_accepted(
        network.ingest_dag_block_packet(
            native_peer.clone(),
            &packet(&child_rlp, &[]),
            &execution,
        )?,
        &child_rlp,
        true,
    );
    assert_peer_marks(
        &network,
        native_peer,
        &[(NETWORK_OBJECT_KIND_DAG_BLOCK, child_hash)],
    )?;

    let native = root
        .ingress
        .transaction_verification_cache
        .dag
        .load(child_hash)
        .unwrap();
    assert_eq!(native.len(), 1);
    assert_eq!(native[0].transaction_rlp(), transaction);
    assert!(
        root.ingress
            .transaction_verification_cache
            .dag
            .load(parent_hash)
            .is_none()
    );
    execution.gas_used.set(TRANSACTION_WEIGHT + 1);
    let replay = peer(14, 10);
    assert_rejected(
        network.ingest_dag_block_packet(replay.clone(), &packet(&child_rlp, &[]), &execution)?,
        NETWORK_INGRESS_STATUS_DAG_BLOCK_MALICIOUS,
        NETWORK_DAG_REJECTION_ACTION_MALICIOUS,
        DAG_VERIFY_REJECT_INCORRECT_TRANSACTIONS_ESTIMATION,
    );
    assert_peer_marks(&network, replay, &[])?;
    let gas_peer = peer(11, 7);
    assert_rejected(
        network.ingest_dag_block_packet(gas_peer.clone(), &child_packet.clone(), &execution)?,
        NETWORK_INGRESS_STATUS_DAG_BLOCK_MALICIOUS,
        NETWORK_DAG_REJECTION_ACTION_MALICIOUS,
        DAG_VERIFY_REJECT_INCORRECT_TRANSACTIONS_ESTIMATION,
    );
    assert_peer_marks(&network, gas_peer, &[])?;
    execution.gas_used.set(TRANSACTION_WEIGHT);

    {
        let requests = execution.requests.borrow();
        assert_eq!(requests.len(), 7);
        for request in requests.iter() {
            assert_eq!(request.proposal_period, 0);
            assert_eq!(request.transactions.len(), 1);
            assert_eq!(request.transactions[0].hash, transaction_hash.0);
            assert_eq!(request.transactions[0].transaction_rlp, transaction);
        }
    }
    assert_eq!(
        root.storage.dag().by_hash_rlp_optional(parent_hash)?,
        Some(parent_rlp)
    );
    assert_eq!(
        root.storage.dag().by_hash_rlp_optional(child_hash)?,
        Some(child_rlp)
    );
    assert_eq!(
        root.storage.transaction().rlp(transaction_hash)?,
        Some(transaction.clone())
    );
    assert_eq!(
        dag_persistence_counters_from_storage(&root.storage)?,
        counters
    );

    child.timestamp += 1;
    let changed_rlp = signed_block(&key, &child);
    let changed_hash = keccak256(&changed_rlp);
    assert_ne!(changed_hash, child_hash);
    let changed_peer = peer(12, 8);
    assert_accepted(
        network.ingest_dag_block_packet(
            changed_peer.clone(),
            &packet(&changed_rlp, &[]),
            &execution,
        )?,
        &changed_rlp,
        false,
    );
    assert_peer_marks(
        &network,
        changed_peer,
        &[(NETWORK_OBJECT_KIND_DAG_BLOCK, changed_hash)],
    )?;
    assert_eq!(
        root.storage.dag().by_hash_rlp_optional(changed_hash)?,
        Some(changed_rlp)
    );

    child.vdf = parent.vdf;
    let invalid_rlp = signed_block(&key, &child);
    let invalid_hash = keccak256(&invalid_rlp);
    let invalid_peer = peer(13, 9);
    assert_rejected(
        network.ingest_dag_block_packet(
            invalid_peer.clone(),
            &packet(&invalid_rlp, &[]),
            &execution,
        )?,
        NETWORK_INGRESS_STATUS_DAG_BLOCK_MALICIOUS,
        NETWORK_DAG_REJECTION_ACTION_MALICIOUS,
        DAG_VERIFY_REJECT_FAILED_VDF_VERIFICATION,
    );
    assert_peer_marks(&network, invalid_peer, &[])?;
    assert_eq!(root.storage.dag().by_hash_rlp_optional(invalid_hash)?, None);
    assert_eq!(execution.requests.borrow().len(), 8);
    assert_eq!(
        dag_persistence_counters_from_storage(&root.storage)?.dag_blocks,
        counters.dag_blocks + 1
    );
    assert_eq!(
        root.storage.transaction().all_nonfinalized_rlp()?,
        [transaction]
    );
    drop(network);
    drop(root);
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[test]
fn dag_ingress_reports_malformed_vdf_before_malformed_attachment() -> Result<()> {
    use crate::consensus_application::DagBlockIngressRequest;

    let path = temp_path("dag-malformed-vdf-before-attachment");
    let key = SigningKey::from_slice(&[0x77; 32])?;
    let input = execution_configuration_bootstrap(path.clone());
    let mut block = DagBlock {
        pivot: input.consensus.dag_transaction.dag.genesis_hash,
        level: 1,
        timestamp: 43,
        vdf: vec![0xc0],
        tips: Vec::new(),
        transactions: Vec::new(),
        signature: [0; 65],
        gas_estimation: 0,
    };
    let root = input.bootstrap()?;
    let ingest = |block: &DagBlock| {
        root.ingress.ingest_dag_block_packet(
            DagBlockIngressRequest {
                block_rlp: signed_block(&key, block),
                transaction_rlps: vec![vec![0xc0]],
                proposed: false,
            },
            &UnusedExecution,
        )
    };
    assert_eq!(
        ingest(&block).unwrap_err().to_string(),
        "decode DAG VDF payload for manager facts"
    );

    block.vdf = encode_legacy_vdf_sortition(&LegacyVdfSortition {
        vrf_proof: [0; 80],
        vdf_proof: Vec::new(),
        vdf_output: Vec::new(),
        difficulty: 0,
    });
    let error = rustaxa_types::LegacyTransactionEnvelope::decode(&[0xc0]).unwrap_err();
    assert_eq!(ingest(&block).unwrap_err().to_string(), error.to_string());

    drop(root);
    std::fs::remove_dir_all(path)?;
    Ok(())
}
