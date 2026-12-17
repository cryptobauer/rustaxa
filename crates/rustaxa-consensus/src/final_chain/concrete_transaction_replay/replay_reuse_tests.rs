use super::*;
use crate::final_chain_execution::FINAL_CHAIN_EXECUTION_TX_KIND_EXTERNAL_EVM_CALL;
use crate::native_projection_context::{
    FinalChainLifecycleEvent, FinalChainLifecycleReceipt, FinalChainNativeInvocationContext,
    FinalChainNativeProjectionContext, FinalChainNativeRawRead,
};
use crate::native_session::{
    FinalChainNativeCallKind, FinalChainNativeInvocationId, FinalChainNativeRequest,
};
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteStorageKey};
use std::cell::RefCell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    FullBoundary(u64),
    ReusedBoundary(u64),
    FullTransition(u64),
    Completed(u64),
}

use Check::{Completed, FullBoundary, FullTransition, ReusedBoundary};

type ChangeBefore = (u64, fn(&mut DposSnapshot));

#[derive(Default)]
struct Trace {
    scalar: bool,
    change_before: Option<ChangeBefore>,
    checks: Vec<Check>,
}

thread_local! {
    static TRACE: RefCell<Option<Trace>> = const { RefCell::new(None) };
}

pub(super) fn change_before_snapshot(index: u64, snapshot: &mut DposSnapshot) {
    TRACE.with_borrow(|trace| {
        if let Some((target, change)) = trace.as_ref().and_then(|trace| trace.change_before)
            && index == target
        {
            change(snapshot);
        }
    });
}

pub(super) fn record_boundary(index: u64, can_reuse: bool) -> bool {
    TRACE.with_borrow_mut(|trace| {
        let Some(trace) = trace else {
            return can_reuse;
        };
        let reuse = can_reuse && !trace.scalar;
        trace.checks.push(if reuse {
            ReusedBoundary(index)
        } else {
            FullBoundary(index)
        });
        reuse
    })
}

pub(super) fn record_full_transition(index: u64) {
    TRACE.with_borrow_mut(|trace| {
        if let Some(trace) = trace {
            trace.checks.push(FullTransition(index));
        }
    });
}

pub(super) fn record_completion(index: u64) {
    TRACE.with_borrow_mut(|trace| {
        if let Some(trace) = trace {
            trace.checks.push(Completed(index));
        }
    });
}

fn trace_replay<T: PartialEq + std::fmt::Debug>(
    replay: impl Fn() -> Result<T>,
    change_before: Option<ChangeBefore>,
    expected: &[Check],
) -> std::result::Result<T, String> {
    let run = |scalar| {
        TRACE.with_borrow_mut(|trace| {
            assert!(trace.is_none());
            *trace = Some(Trace {
                scalar,
                change_before,
                ..Default::default()
            });
        });
        let result = replay().map_err(|error| error.to_string());
        let checks = TRACE.with_borrow_mut(|trace| trace.take().unwrap().checks);
        (result, checks)
    };
    let (scalar, scalar_checks) = run(true);
    let (candidate, candidate_checks) = run(false);
    assert_eq!(candidate, scalar);
    assert_eq!(candidate_checks, expected);
    let mut scalar_expected = Vec::new();
    for (position, check) in expected.iter().copied().enumerate() {
        if let ReusedBoundary(index) = check {
            scalar_expected.push(FullBoundary(index));
            if expected.get(position + 1) == Some(&Completed(index)) {
                scalar_expected.push(FullTransition(index));
            }
        } else {
            scalar_expected.push(check);
        }
    }
    assert_eq!(scalar_checks, scalar_expected);
    candidate
}

const INITIAL_BALANCE: u64 = 1_000_000;
const SENDER: [u8; 20] = [0x51; 20];
const RECIPIENT: [u8; 20] = [0x52; 20];
const REQUEST: [u8; 32] = [0x53; 32];
const HEAD: FinalChainBlockNumber = FinalChainBlockNumber::GENESIS;

struct Fixture {
    chain: FinalChain,
    identity: FinalChainProjectionIdentity,
    transactions: Vec<FinalChainEvmTransactionInput>,
    effects: Vec<FinalChainConcreteTransactionEffect>,
    context: FinalChainNativeProjectionContext,
}

impl Fixture {
    fn new(name: &str, transfers: u32) -> Self {
        let path = crate::test_paths::new_path(&format!("rustaxa-replay-reuse-{name}"));
        let storage = Arc::new(Storage::new(rustaxa_storage::Config::new(path)).unwrap());
        let chain = FinalChain::new_with_rewards_config(
            storage,
            INITIAL_BALANCE.into(),
            0,
            vec![GenesisAccount {
                address: SENDER,
                balance: rustaxa_types::FinalChainAccountBalance::new_account(U256::from(
                    INITIAL_BALANCE,
                )),
            }],
            vec![],
            GenesisDposConfig::default(),
            FinalChainRewardsConfig {
                cornus_period: FinalChainBlockNumber::MAX,
                fix_redelegate_block_num: HEAD,
                ..Default::default()
            },
        )
        .unwrap();
        chain
            .authorize_reward_scheduler_joint_startup(91, HEAD)
            .unwrap();
        chain.complete_reward_scheduler_recovery(91).unwrap();
        let mut fixture = Self {
            chain,
            identity: FinalChainProjectionIdentity {
                request_id: REQUEST,
                state_api_epoch: 91,
                block_number: 1.into(),
                block_author: [0; 20],
            },
            transactions: Vec::new(),
            effects: Vec::new(),
            context: FinalChainNativeProjectionContext {
                request_id: REQUEST,
                projection_hash: [0; 32],
                invocations: Vec::new(),
                rewards: Default::default(),
                lifecycle: Vec::new(),
            },
        };
        for nonce in 0..u64::from(transfers) {
            fixture.push_transfer(nonce);
        }
        fixture
    }

    fn snapshot(&self) -> DposSnapshot {
        self.chain.dpos_snapshot_at_finalized_block(HEAD).unwrap()
    }

    fn push(
        &mut self,
        mut transaction: FinalChainEvmTransactionInput,
        mut effect: FinalChainConcreteTransactionEffect,
        events: Vec<FinalChainLifecycleEvent>,
    ) {
        let index = u32::try_from(self.transactions.len()).unwrap();
        transaction.position = index.into();
        transaction.hash = [u8::try_from(index + 1).unwrap(); 32];
        effect.index = u64::from(index);
        effect.transaction_rlp = encode_concrete_evm_transaction(&transaction);
        self.context.lifecycle.push(FinalChainLifecycleReceipt {
            logical_state: None,
            transaction_position: index,
            transaction_hash: transaction.hash,
            token: 1,
            event_count: events.len(),
            events,
        });
        self.transactions.push(transaction);
        self.effects.push(effect);
    }

    fn push_transfer(&mut self, nonce: u64) {
        let gas = intrinsic_gas(&[], false).unwrap();
        let account = |address, nonce, balance: u64| {
            let mut raw = rlp::RlpStream::new_list(5);
            raw.append(&nonce);
            raw.append(&U256::from(balance));
            raw.append_empty_data();
            raw.append_empty_data();
            raw.append(&0u64);
            FinalChainConcreteAccountProjection {
                address,
                raw_account_rlp: raw.out().to_vec(),
            }
        };
        let mut receipt = rlp::RlpStream::new_list(6);
        receipt.append_empty_data();
        receipt.append(&[0u8; 20].as_slice());
        receipt.begin_list(0);
        receipt.append(&gas);
        receipt.append_empty_data();
        receipt.append_empty_data();
        self.push(
            FinalChainEvmTransactionInput {
                position: Default::default(),
                hash: [0; 32],
                sender: SENDER,
                receiver: Some(RECIPIENT),
                nonce: nonce.into(),
                value: U256::one().into(),
                gas_price: U256::one().into(),
                gas_limit: gas.into(),
                data: Vec::new(),
                rlp: Vec::new(),
                kind: FINAL_CHAIN_EXECUTION_TX_KIND_NATIVE_VALUE_TRANSFER,
                is_system: false,
            },
            FinalChainConcreteTransactionEffect {
                execution_result_rlp: receipt.out().to_vec(),
                accounts: vec![
                    account(SENDER, nonce + 1, INITIAL_BALANCE - (nonce + 1) * (gas + 1)),
                    account(RECIPIENT, 0, nonce + 1),
                ],
                ..Default::default()
            },
            vec![FinalChainLifecycleEvent::TransactionEnd { observations: 0 }],
        );
    }

    fn push_native_query(&mut self) {
        let transaction = u32::try_from(self.transactions.len()).unwrap();
        let mut input = DPOS_GET_TOTAL_DELEGATION_SELECTOR.to_vec();
        input.extend(abi_word_from_address(RECIPIENT));
        let supplied_gas = 100_000;
        self.context
            .invocations
            .push(FinalChainNativeInvocationContext {
                request: FinalChainNativeRequest {
                    id: FinalChainNativeInvocationId {
                        transaction: transaction.into(),
                        sequence: 0,
                    },
                    period: self.identity.block_number,
                    depth: 1,
                    kind: FinalChainNativeCallKind::Call,
                    is_static: false,
                    caller: RECIPIENT,
                    contract: DPOS_CONTRACT_ADDRESS,
                    state_address: DPOS_CONTRACT_ADDRESS,
                    value: Default::default(),
                    input: input.clone(),
                    supplied_gas: supplied_gas.into(),
                },
                accounts: vec![],
                raw_reads: vec![],
                ordinary_mutations: vec![],
                raw_mutations: vec![],
            });
        self.push(
            FinalChainEvmTransactionInput {
                position: Default::default(),
                hash: [0; 32],
                sender: SENDER,
                receiver: Some(RECIPIENT),
                nonce: Default::default(),
                value: Default::default(),
                gas_price: Default::default(),
                gas_limit: supplied_gas.into(),
                data: vec![0],
                rlp: Vec::new(),
                kind: FINAL_CHAIN_EXECUTION_TX_KIND_EXTERNAL_EVM_CALL,
                is_system: false,
            },
            FinalChainConcreteTransactionEffect {
                invocations: vec![FinalChainConcreteInvocation {
                    transaction_index: u64::from(transaction),
                    depth: 1,
                    caller: RECIPIENT,
                    contract: DPOS_CONTRACT_ADDRESS,
                    input,
                    output: abi_word_from_u64(0).to_vec(),
                    supplied_gas,
                    ..Default::default()
                }],
                ..Default::default()
            },
            vec![
                FinalChainLifecycleEvent::NativeStarted {
                    transaction,
                    sequence: 0,
                },
                FinalChainLifecycleEvent::NativeObserved {
                    transaction,
                    sequence: 0,
                },
                FinalChainLifecycleEvent::TransactionEnd { observations: 1 },
            ],
        );
    }

    fn replay(&self, before: DposSnapshot) -> Result<(Vec<u8>, Vec<u8>)> {
        let (accounts, dpos) = self.chain.replay_concrete_transaction_effects(
            &self.identity,
            HEAD,
            &self.transactions,
            &self.effects,
            &mut Some(self.chain.begin_native_session(1.into(), HEAD)?),
            Some(&self.context),
            None,
            Some(([0; 32], 0)),
            self.chain.current_account_snapshot()?,
            before,
        )?;
        Ok((
            encode_account_snapshot_rlp(&accounts),
            encode_dpos_snapshot_rlp(&dpos)?,
        ))
    }

    fn project(
        &self,
        storage: Vec<FinalChainConcreteStorageProjection>,
    ) -> Result<(Vec<u8>, Vec<u8>)> {
        let projection = FinalChainConcreteStateProjection {
            transaction_effects: self.effects.clone(),
            storage,
            ..Default::default()
        };
        let plan = FinalChainPreparedExternalEvmRewardsStatsPlan {
            request_id: REQUEST,
            period: 1.into(),
            expected_prior_head: HEAD,
            expected_runtime_generation: 0,
            distribution_stats: vec![],
            storage_update: FinalChainExternalEvmRewardsStatsUpdate {
                current_period: 1.into(),
                cache_current_period: false,
                clear_cached_stats: false,
                current_block_stats_rlp: vec![],
            },
        };
        let (dpos, accounts, _) = self.chain.external_evm_concrete_projection(
            FinalChainProjectionIdentity { ..self.identity },
            &self.transactions,
            &projection,
            &plan,
            &[],
            (Some(&self.context), None),
        )?;
        Ok((accounts, dpos))
    }
}

#[test]
fn replay_reuse_checks_first_transfer_and_finishes_rewards() {
    let mut fixture = Fixture::new("final", 3);
    fixture.context.rewards.raw_reads = [4, 5]
        .map(|prefix| FinalChainNativeRawRead {
            address: DPOS_CONTRACT_ADDRESS,
            key: ConcreteStorageKey(concrete_storage_key(&[&[prefix]])),
            value: ConcreteRead::Absent,
        })
        .into();
    let checks = [
        FullBoundary(0),
        FullTransition(0),
        Completed(0),
        ReusedBoundary(1),
        Completed(1),
        ReusedBoundary(2),
        Completed(2),
    ];
    trace_replay(|| fixture.project(vec![]), None, &checks).unwrap();

    let row = FinalChainConcreteStorageProjection {
        contract: DPOS_CONTRACT_ADDRESS,
        key: concrete_storage_key(&[&[4]]),
        value: vec![0xff],
    };
    let error = trace_replay(|| fixture.project(vec![row.clone()]), None, &checks).unwrap_err();
    assert!(error.starts_with("FINAL_CHAIN_CONCRETE_FINAL_STORAGE_VALUE_MISMATCH"));
}

#[test]
fn replay_reuse_keeps_first_boundary_error_in_order() {
    let mut fixture = Fixture::new("first-malformed", 2);
    let mut malformed = fixture.snapshot();
    malformed.validator_order.push(RECIPIENT);
    let expected = canonical_concrete_precompile_storage(&malformed, true)
        .unwrap_err()
        .to_string();
    fixture
        .chain
        .dpos_snapshots
        .lock()
        .unwrap()
        .insert(HEAD, malformed);
    assert_eq!(
        trace_replay(
            || fixture.replay(fixture.snapshot()),
            None,
            &[FullBoundary(0)]
        )
        .unwrap_err(),
        expected,
    );
    fixture.effects[0].transaction_rlp.clear();
    assert_eq!(
        trace_replay(|| fixture.replay(fixture.snapshot()), None, &[]).unwrap_err(),
        "FINAL_CHAIN_CONCRETE_TRANSACTION_EFFECT_IDENTITY_MISMATCH",
    );
}

#[test]
fn replay_reuse_checks_changed_snapshot_after_a_hit() {
    let mut fixture = Fixture::new("changed-snapshot", 4);
    fixture.transactions[2].kind = FINAL_CHAIN_EXECUTION_TX_KIND_EXTERNAL_EVM_CALL;
    fixture.effects[2].transaction_rlp = encode_concrete_evm_transaction(&fixture.transactions[2]);
    let change = |snapshot: &mut DposSnapshot| {
        snapshot.slashing_double_voting_proofs.insert([0x54; 32]);
    };
    let checks = [
        FullBoundary(0),
        FullTransition(0),
        Completed(0),
        ReusedBoundary(1),
        Completed(1),
        FullBoundary(2),
        FullTransition(2),
    ];
    let error = trace_replay(
        || fixture.replay(fixture.snapshot()),
        Some((2, change)),
        &checks,
    )
    .unwrap_err();
    assert!(
        error.starts_with(
            "FINAL_CHAIN_CONCRETE_STORAGE_ROW_MISSING:TRANSACTION:transaction=Some(2)"
        )
    );
}

#[test]
fn replay_reuse_checks_inconsistent_active_snapshot() {
    let mut fixture = Fixture::new("active-snapshot", 3);
    let change = |snapshot: &mut DposSnapshot| snapshot.total_vote_count = 1;
    assert_eq!(
        trace_replay(
            || fixture.replay(fixture.snapshot()),
            Some((2, change)),
            &[
                FullBoundary(0),
                FullTransition(0),
                Completed(0),
                ReusedBoundary(1),
                Completed(1),
                FullBoundary(2),
            ],
        )
        .unwrap_err(),
        "FINAL_CHAIN_CONCRETE_NATIVE_DPOS_EFFECT_MISMATCH",
    );
    // The vote count is deferred until rewards. A successful full transition
    // with an inconsistent active snapshot cannot seed reuse for the next one.
    fixture.transactions[0].kind = FINAL_CHAIN_EXECUTION_TX_KIND_EXTERNAL_EVM_CALL;
    fixture.effects[0].transaction_rlp = encode_concrete_evm_transaction(&fixture.transactions[0]);
    trace_replay(
        || fixture.replay(fixture.snapshot()),
        Some((0, change)),
        &[
            FullBoundary(0),
            FullTransition(0),
            Completed(0),
            FullBoundary(1),
            FullTransition(1),
            Completed(1),
            ReusedBoundary(2),
            Completed(2),
        ],
    )
    .unwrap();
}

#[test]
fn replay_reuse_checks_malformed_rows_and_missing_lifecycle_after_a_hit() {
    let mut fixture = Fixture::new("malformed-evidence", 4);
    fixture.effects[2]
        .storage
        .push(FinalChainConcreteStorageProjection {
            contract: DPOS_CONTRACT_ADDRESS,
            key: [0x55; 32],
            value: vec![1],
        });
    let checks = [
        FullBoundary(0),
        FullTransition(0),
        Completed(0),
        ReusedBoundary(1),
        Completed(1),
        FullBoundary(2),
    ];
    assert_eq!(
        trace_replay(|| fixture.replay(fixture.snapshot()), None, &checks).unwrap_err(),
        "FINAL_CHAIN_NATIVE_CONTEXT_TRANSACTION_STORAGE_MISMATCH",
    );
    fixture.effects[2].storage.clear();
    fixture.context.lifecycle.remove(2);
    let mut checks = checks;
    checks[5] = ReusedBoundary(2);
    assert_eq!(
        trace_replay(|| fixture.replay(fixture.snapshot()), None, &checks).unwrap_err(),
        "FINAL_CHAIN_NATIVE_LIFECYCLE_TRANSACTION_MISSING",
    );
}

#[test]
fn replay_reuse_rechecks_first_transfer_after_native_call() {
    let mut fixture = Fixture::new("native-query", 2);
    fixture.push_native_query();
    fixture.push_transfer(2);
    fixture.push_transfer(3);
    let checks = [
        FullBoundary(0),
        FullTransition(0),
        Completed(0),
        ReusedBoundary(1),
        Completed(1),
        FullBoundary(2),
        FullTransition(2),
        Completed(2),
        FullBoundary(3),
        FullTransition(3),
        Completed(3),
        ReusedBoundary(4),
        Completed(4),
    ];
    trace_replay(|| fixture.replay(fixture.snapshot()), None, &checks).unwrap();

    fixture.effects[2].invocations[0].output[0] = 1;
    assert_eq!(
        trace_replay(|| fixture.replay(fixture.snapshot()), None, &checks[..6]).unwrap_err(),
        "FINAL_CHAIN_NATIVE_CONTEXT_OUTCOME_MISMATCH",
    );
}

#[test]
fn external_transfers_reuse_the_boundary_without_skipping_account_effects() {
    let mut fixture = Fixture::new("external-reuse", 4);
    for tx in &mut fixture.transactions[1..3] {
        tx.kind = FINAL_CHAIN_EXECUTION_TX_KIND_EXTERNAL_EVM_CALL;
    }
    let checks = [
        FullBoundary(0),
        FullTransition(0),
        Completed(0),
        ReusedBoundary(1),
        Completed(1),
        ReusedBoundary(2),
        Completed(2),
        ReusedBoundary(3),
        Completed(3),
    ];
    trace_replay(|| fixture.replay(fixture.snapshot()), None, &checks).unwrap();
}
