//! Synthetic signed candidate tests over observed genesis rows; no reference output is generated.
mod ordered_scenario;

use ordered_scenario::ordered_probe_scenario;

use super::{
    PbftExecutionObserver, PbftProbeOwnerBinding, PbftSystemExecutionPolicy, probe_period,
    probe_period_with_observer,
};
use anyhow::{Context, Result, ensure};
use ethereum_types::{H256, U256};
use k256::ecdsa::SigningKey;
use revm::primitives::keccak256;
use rlp::RlpStream;
use rustaxa_consensus::{pbft_execution_validation::*, *};
use rustaxa_storage::{ConcreteCheckpointReaders, ConcreteExecutionProbe, ConcreteStateLifecycle};
use rustaxa_types::{
    LegacyTransactionEnvelope, concrete_state::ConcreteStateIdentity, dag::DagBlock,
    evm_correction::CorrectionStage,
};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

#[allow(dead_code)]
#[path = "../../../rustaxa-evm/tests/support/mixed_genesis.rs"]
mod mixed_genesis;

#[path = "../../../rustaxa-storage/src/test_paths.rs"]
mod test_paths;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Observed {
    entered: Vec<u32>,
    completed: Vec<(
        u32,
        rustaxa_evm::contracts::TransactionExecutionResult,
        Vec<rustaxa_evm::contracts::ConsensusNativeObservation>,
        usize,
        ConcreteStateIdentity,
    )>,
}
impl PbftExecutionObserver for Observed {
    fn transaction_started(&mut self, tx: &rustaxa_evm::contracts::ExecutionTransaction) {
        self.entered.push(tx.position.as_u32());
    }
    fn transaction_completed(
        &mut self,
        tx: &rustaxa_evm::contracts::ExecutionTransaction,
        result: &rustaxa_evm::contracts::TransactionExecutionResult,
        native: &[rustaxa_evm::contracts::ConsensusNativeObservation],
        raw_writes: usize,
        state: ConcreteStateIdentity,
    ) {
        self.completed.push((
            tx.position.as_u32(),
            result.clone(),
            native.to_vec(),
            raw_writes,
            state,
        ));
    }
}

fn hash(bytes: &[u8]) -> [u8; 32] {
    keccak256(bytes).0
}
fn bytes(value: &Value) -> Vec<u8> {
    hex::decode(value.as_str().unwrap().trim_start_matches("0x")).unwrap()
}
fn fixture() -> Value {
    serde_json::from_str(include_str!(
        "../../tests/fixtures/mixed_workload_local_observer.json"
    ))
    .unwrap()
}
fn scratch() -> PathBuf {
    test_paths::new_path("ordered-probe-test")
}
struct StartupLeaf<'a>(&'a ConcreteStateLifecycle);
impl ConsensusExecutionPort for StartupLeaf<'_> {
    fn load_final_chain_committed_state(
        &self,
        request: &FinalChainExternalEvmPreflightRequest,
    ) -> Result<FinalChainExternalEvmPreflightReport> {
        let observed = self.0.observation()?;
        ensure!(observed.identity.chain_id == request.concrete_chain_identity);
        Ok(FinalChainExternalEvmPreflightReport {
            request_id: request.request_id,
            state_api_epoch: 1,
            committed: FinalChainExternalEvmCommittedStateDescriptor {
                period: observed.committed.period,
                state_root: observed.committed.state_root,
            },
            concrete_provenance_rlp: observed.provenance_rlp,
            pending_concrete_marker_rlp: observed.pending_marker_rlp,
            succeeded: true,
            error_code: String::new(),
        })
    }
    fn load_pillar_anchor_state(
        &self,
        _: &PillarAnchorStateRequest,
    ) -> Result<PillarAnchorStateReport> {
        anyhow::bail!("unexpected pillar read")
    }
}
/// Synthetic test checks only; this is not production owner authority.
struct SyntheticKernelBinding<'a> {
    chain: &'a FinalChain,
    path: &'a Path,
    expected: PbftExecutionContextFacts,
}
impl PbftProbeOwnerBinding for SyntheticKernelBinding<'_> {
    fn validate(&self, context: &PbftExecutionContext) -> Result<Option<PbftExecutionUnavailable>> {
        let observed = ConcreteStateLifecycle::inspect_existing(
            self.path,
            self.chain.concrete_chain_identity()?,
        )?;
        Ok((context.facts() != &self.expected
            || observed.committed != self.expected.prior
            || observed.generation != self.expected.concrete_generation
            || hash(&observed.provenance_rlp) != self.expected.concrete_provenance_digest
            || self.chain.last_block_number_typed()? != self.expected.prior.period)
            .then_some(PbftExecutionUnavailable::StateChanged))
    }
}

/// Synthetic native/configuration facts; concrete facts come from this owner.
struct BorrowedSyntheticKernelBinding<'a> {
    chain: &'a FinalChain,
    owner: &'a ConcreteStateLifecycle,
    expected: PbftExecutionContextFacts,
}
impl PbftProbeOwnerBinding for BorrowedSyntheticKernelBinding<'_> {
    fn validate(&self, context: &PbftExecutionContext) -> Result<Option<PbftExecutionUnavailable>> {
        let observed = self.owner.observation()?;
        Ok((context.facts() != &self.expected
            || observed.identity.chain_id != self.chain.concrete_chain_identity()?
            || observed.committed != self.expected.prior
            || observed.generation != self.expected.concrete_generation
            || hash(&observed.provenance_rlp) != self.expected.concrete_provenance_digest
            || !observed.pending_marker_rlp.is_empty()
            || self.chain.last_block_number_typed()? != self.expected.prior.period)
            .then_some(PbftExecutionUnavailable::StateChanged))
    }
}
fn sign(bytes: &[u8], key: &SigningKey) -> Vec<u8> {
    let (signature, recovery) = key.sign_prehash_recoverable(&hash(bytes)).unwrap();
    let mut result = signature.to_bytes().to_vec();
    result.push(recovery.to_byte());
    result
}
fn request(
    fixture: &Value,
    facts: PbftExecutionContextFacts,
    transactions: Vec<Vec<u8>>,
) -> PbftExecutionRequest {
    let context = PbftExecutionContext::new(facts).unwrap();
    let key = SigningKey::from_slice(&bytes(&fixture["inputs"]["pbft_private_key"])).unwrap();
    let envelopes: Vec<_> = transactions
        .into_iter()
        .map(|tx| LegacyTransactionEnvelope::decode(&tx).unwrap())
        .collect();
    let mut dag = DagBlock {
        pivot: H256::zero(),
        level: 1,
        timestamp: context.facts().timestamp,
        vdf: vec![],
        tips: vec![],
        transactions: envelopes.iter().map(|tx| tx.hash).collect(),
        signature: [0; 65],
        gas_estimation: 1_000_000,
    };
    let (signature, recovery) = key
        .sign_prehash_recoverable(dag.signing_hash().as_bytes())
        .unwrap();
    dag.signature[..64].copy_from_slice(&signature.to_bytes());
    dag.signature[64] = recovery.to_byte();
    let mut raw = RlpStream::new_list(8);
    raw.append(&dag.pivot)
        .append(&dag.level)
        .append(&dag.timestamp)
        .append(&dag.vdf)
        .append_list(&dag.tips)
        .append_list(&dag.transactions)
        .append(&dag.signature.as_slice())
        .append(&dag.gas_estimation);
    let dag_bytes = raw.out().to_vec();
    let dag_hash = H256(hash(&dag_bytes));
    let mut order = RlpStream::new_list(1);
    order.begin_list(1).append(&dag_hash.0.as_slice());
    let order_hash = H256(hash(&order.out()));
    let fields = |out: &mut RlpStream| {
        out.append(&H256(context.facts().previous_pbft_hash))
            .append(&dag_hash)
            .append(&order_hash)
            .append(&H256::zero())
            .append(&context.facts().period.as_u64())
            .append(&context.facts().timestamp)
            .begin_list(0);
    };
    let mut unsigned = RlpStream::new_list(7);
    fields(&mut unsigned);
    let signature = sign(&unsigned.out(), &key);
    let mut block = RlpStream::new_list(8);
    fields(&mut block);
    block.append(&signature);
    let snapshot = PbftExecutionSnapshot::new(
        block.out().to_vec(),
        vec![rustaxa_consensus::dag::DagSyncBlockRlp {
            hash: dag_hash,
            block_rlp: dag_bytes,
        }],
        envelopes
            .into_iter()
            .map(|tx| PbftExecutionTransactionLookup::Included {
                hash: tx.hash,
                rlp: tx.rlp,
            })
            .collect(),
        vec![],
        &context,
        PbftExecutionInputLimits {
            maximum_bytes: 2_000_000,
            maximum_transactions: 100,
            maximum_dag_blocks: 10,
        },
    )
    .unwrap();
    PbftExecutionRequest::new(Arc::new(snapshot), context).unwrap()
}
fn transaction(fixture: &Value, nonce: u64, receiver: [u8; 20], input: &[u8], gas: u64) -> Vec<u8> {
    let chain_id = fixture["configuration"]["chain_id"].as_u64().unwrap();
    let key = SigningKey::from_slice(&bytes(&fixture["inputs"]["sender_private_key"])).unwrap();
    let fields = |out: &mut RlpStream| {
        out.append(&nonce)
            .append(&1_u8)
            .append(&gas)
            .append(&receiver.as_slice())
            .append(&0_u8)
            .append(&input);
    };
    let mut unsigned = RlpStream::new_list(9);
    fields(&mut unsigned);
    unsigned.append(&chain_id).append(&0_u8).append(&0_u8);
    let (signature, recovery) = key
        .sign_prehash_recoverable(&hash(&unsigned.out()))
        .unwrap();
    let signature = signature.to_bytes();
    let mut signed = RlpStream::new_list(9);
    fields(&mut signed);
    signed
        .append(&(chain_id * 2 + 35 + u64::from(recovery.to_byte())))
        .append(&U256::from_big_endian(&signature[..32]))
        .append(&U256::from_big_endian(&signature[32..]));
    signed.out().to_vec()
}
fn malformed() -> Vec<u8> {
    let word = |n: u64| {
        let mut out = [0; 32];
        out[24..].copy_from_slice(&n.to_be_bytes());
        out
    };
    let mut out = vec![0xfa, 0xc7, 0xc9, 0x4a];
    out.extend(word(64));
    out.extend(word(128));
    for _ in 0..2 {
        out.extend(word(1));
        out.push(0xc0);
        out.extend([0; 31]);
    }
    out
}

#[derive(Clone, Copy)]
enum TestCorrectionPolicy {
    Fixed(CorrectionStage),
    Activation(u64),
}

impl TestCorrectionPolicy {
    fn apply(self, chain: FinalChain) -> FinalChain {
        match self {
            Self::Fixed(stage) => chain.with_correction_stage(stage),
            Self::Activation(period) => chain.with_correction_activation(Some(period.into())),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ProbeReport {
    facts: PbftExecutionContextFacts,
    outcomes: Vec<(PbftExecutionValidation, Observed)>,
}

#[test]
fn ordered_real_genesis_prefix_native_hard_error_and_reopen() -> Result<()> {
    let directory = scratch();
    ordered_probe_scenario(
        &directory,
        true,
        TestCorrectionPolicy::Fixed(CorrectionStage::SlashingHardError),
        false,
        false,
    )?;
    std::fs::remove_dir_all(&directory)?;
    Ok(())
}

#[test]
fn period_probe_accepts_constructor_period_selection() -> Result<()> {
    compare_policy_probes(
        TestCorrectionPolicy::Activation(1),
        CorrectionStage::SlashingHardError,
        false,
        false,
    )
}

#[test]
fn period_probe_rejects_schedule_stage_mismatch() -> Result<()> {
    compare_policy_probes(
        TestCorrectionPolicy::Activation(2),
        CorrectionStage::Historical,
        true,
        true,
    )
}

fn compare_policy_probes(
    scheduled: TestCorrectionPolicy,
    fixed: CorrectionStage,
    historical: bool,
    check_mismatch: bool,
) -> Result<()> {
    let directory = scratch();
    let scheduled =
        ordered_probe_scenario(&directory, true, scheduled, historical, check_mismatch)?;
    let before_application = logical_rows(&directory.join("application"), true)?;
    let before_concrete = logical_rows(&directory.join("concrete"), false)?;
    let fixed = ordered_probe_scenario(
        &directory,
        false,
        TestCorrectionPolicy::Fixed(fixed),
        historical,
        false,
    )?;
    assert_eq!(scheduled.facts, fixed.facts);
    assert_eq!(scheduled, fixed);
    assert_eq!(
        logical_rows(&directory.join("application"), true)?,
        before_application
    );
    assert_eq!(
        logical_rows(&directory.join("concrete"), false)?,
        before_concrete
    );
    std::fs::remove_dir_all(&directory)?;
    Ok(())
}

#[test]
fn policy_digest_binds_every_configured_field() -> Result<()> {
    let policy = PbftSystemExecutionPolicy::new([1; 20], 10, 100, 5)?;
    for other in [
        PbftSystemExecutionPolicy::new([2; 20], 10, 100, 5)?,
        PbftSystemExecutionPolicy::new([1; 20], 11, 100, 5)?,
        PbftSystemExecutionPolicy::new([1; 20], 10, 101, 5)?,
        PbftSystemExecutionPolicy::new([1; 20], 10, 100, 6)?,
    ] {
        assert_ne!(policy.digest(), other.digest());
    }
    assert!(PbftSystemExecutionPolicy::new([1; 20], 0, 0, 0).is_err());
    Ok(())
}

type LogicalRows = Vec<(String, Vec<(Vec<u8>, Vec<u8>)>)>;

/// All writable owners and retained views must be closed before this read.
fn logical_rows(path: &Path, application: bool) -> Result<LogicalRows> {
    let directory = if application {
        path.join("db")
    } else {
        path.to_path_buf()
    };
    let path = directory.as_path();
    let options = rocksdb::Options::default();
    let mut columns = rocksdb::DB::list_cf(&options, path)?;
    columns.sort();
    let descriptors = columns
        .iter()
        .map(|name| {
            if application && name != "default" {
                Ok(rustaxa_storage::Column::from_name(name)?.descriptor(&options))
            } else {
                if !application {
                    ensure!(
                        matches!(
                            name.as_str(),
                            "default" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8"
                        ),
                        "unknown concrete column"
                    );
                }
                Ok(rocksdb::ColumnFamilyDescriptor::new(name, options.clone()))
            }
        })
        .collect::<Result<Vec<_>>>()?;
    let db = rocksdb::DB::open_cf_descriptors_read_only(&options, path, descriptors, false)?;
    columns
        .into_iter()
        .map(|column| {
            let handle = db.cf_handle(&column).context("logical column")?;
            let values = db
                .iterator_cf(&handle, rocksdb::IteratorMode::Start)
                .map(|row| row.map(|(key, value)| (key.to_vec(), value.to_vec())))
                .collect::<Result<Vec<_>, _>>()?;
            Ok((column, values))
        })
        .collect()
}
