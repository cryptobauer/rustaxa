use super::*;
use crate::{
    contracts::{
        BlockHashRead, BlockHashReadError, ExecutionBlockContext, ExecutionGasPrice,
        ExecutionTransaction, ExecutionTransactionKind, ExecutionValue, TransactionExecutionResult,
    },
    driver::{NativeAddressClassifier, execute_top_level_call},
    envelope::EnvelopeRules,
    profile::ExecutionProfile,
};
use rustaxa_types::{
    FinalChainBlockNumber, FinalChainGas, FinalChainNonce, concrete_state::ConcreteAccountBalance,
};

const CONTRACT: JournalAddress = [3; 20];
const SENDER: JournalAddress = [1; 20];
const AUTHOR: JournalAddress = [2; 20];
const FIRST: ConcreteStorageKey = ConcreteStorageKey([1; 32]);
const SECOND: ConcreteStorageKey = ConcreteStorageKey([2; 32]);
const THIRD: ConcreteStorageKey = ConcreteStorageKey([3; 32]);
const FOURTH: ConcreteStorageKey = ConcreteStorageKey([4; 32]);

#[derive(Default)]
struct Parent {
    accounts: BTreeMap<JournalAddress, ConcreteAccountRecord>,
    storage: BTreeMap<(JournalAddress, ConcreteStorageKey), Vec<u8>>,
    code: BTreeMap<Word, Vec<u8>>,
}

impl ConcreteExecutionRead for Parent {
    fn identity(&self) -> ConcreteStateIdentity {
        ConcreteStateIdentity {
            period: FinalChainBlockNumber::GENESIS,
            state_root: [7; 32],
        }
    }

    fn account(
        &self,
        address: JournalAddress,
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        Ok(self
            .accounts
            .get(&address)
            .cloned()
            .map_or(ConcreteRead::Absent, ConcreteRead::Present))
    }

    fn storage(
        &self,
        address: JournalAddress,
        key: ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        Ok(self
            .storage
            .get(&(address, key))
            .cloned()
            .map_or(ConcreteRead::Absent, ConcreteRead::Present))
    }

    fn code(&self, hash: Word) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        Ok(self
            .code
            .get(&hash)
            .cloned()
            .map_or(ConcreteRead::Absent, ConcreteRead::Present))
    }
}

impl BlockHashRead for Parent {
    fn block_hash(&self, _: FinalChainBlockNumber) -> Result<Word, BlockHashReadError> {
        unreachable!("test bytecode has no BLOCKHASH")
    }
}

impl NativeAddressClassifier for Parent {
    fn is_native_address(&self, _: FinalChainBlockNumber, _: JournalAddress) -> bool {
        false
    }
}

fn account(nonce: u64, balance: u64, root: Option<Word>, code: &[u8]) -> ConcreteAccountRecord {
    record(ConcreteAccount {
        nonce: nonce.into(),
        balance: ConcreteAccountBalance::new(balance.into()),
        storage_root: root,
        code_hash: (!code.is_empty()).then(|| rustaxa_types::keccak256(code).0),
        code_size: code.len() as u64,
    })
}

#[test]
fn diff_uses_the_settled_prefix_and_ignores_reverted_and_same_value_slots() {
    let mut parent = Parent::default();
    parent
        .accounts
        .insert(CONTRACT, account(1, 0, Some([7; 32]), &[]));
    parent.storage.insert((CONTRACT, THIRD), vec![7]);
    let mut prefix = DashboardState::new(&parent);
    let mut journal = prefix.journal(CorrectionStage::Historical);
    journal
        .set_ordinary_storage(CONTRACT, FIRST, 3u8.into())
        .unwrap();
    journal
        .set_ordinary_storage(CONTRACT, SECOND, 6u8.into())
        .unwrap();
    journal.set_transient_storage(CONTRACT, THIRD, [0xff; 32]);
    let settled = journal.settle_transaction().unwrap();
    prefix.apply(settled, &|| true).unwrap();

    let mut target = prefix.dashboard_diff_baseline();
    let mut journal = target.journal(CorrectionStage::Historical);
    assert_eq!(journal.transient_storage(CONTRACT, THIRD), [0; 32]);
    assert_eq!(
        journal.ordinary_storage(CONTRACT, FIRST).unwrap(),
        (3u8.into(), 3u8.into())
    );
    journal
        .set_ordinary_storage(CONTRACT, FIRST, 4u8.into())
        .unwrap();
    journal
        .set_ordinary_storage(CONTRACT, FIRST, 5u8.into())
        .unwrap();
    journal
        .set_ordinary_storage(CONTRACT, SECOND, 6u8.into())
        .unwrap();
    journal
        .set_ordinary_storage(CONTRACT, THIRD, BigUint::default())
        .unwrap();
    let child = journal.checkpoint();
    journal
        .set_ordinary_storage(CONTRACT, FOURTH, 10u8.into())
        .unwrap();
    journal.revert_checkpoint(child).unwrap();
    let settled = journal.settle_transaction().unwrap();
    target.apply(settled, &|| true).unwrap();

    let (status, diff) = target.dashboard_diff(&|| true).unwrap();
    assert_eq!(status, ReplayStatus::Complete);
    assert_eq!(diff["omitted"], 0);
    let accounts = diff["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0]["before"], accounts[0]["after"]);
    assert_eq!(
        accounts[0]["storage"],
        json!([
            { "slot": hex(&FIRST.0), "before": hex(&word(&[3]).unwrap()), "after": hex(&word(&[5]).unwrap()) },
            { "slot": hex(&THIRD.0), "before": hex(&word(&[7]).unwrap()), "after": hex(&[0; 32]) },
        ])
    );
    assert_eq!(
        prefix
            .journal(CorrectionStage::Historical)
            .ordinary_storage(CONTRACT, FIRST)
            .unwrap(),
        (3u8.into(), 3u8.into())
    );
}

#[test]
fn newly_staged_slots_are_visible_without_a_parent_storage_root() {
    let parent = Parent::default();
    let mut prefix = DashboardState::new(&parent);
    let mut journal = prefix.journal(CorrectionStage::Historical);
    journal
        .set_nonce(CONTRACT, FinalChainNonce::from_u64(1))
        .unwrap();
    journal
        .set_ordinary_storage(CONTRACT, FIRST, 3u8.into())
        .unwrap();
    let settled = journal.settle_transaction().unwrap();
    prefix.apply(settled, &|| true).unwrap();
    let mut target = prefix.dashboard_diff_baseline();
    let mut journal = target.journal(CorrectionStage::Historical);
    assert_eq!(
        journal.ordinary_storage(CONTRACT, FIRST).unwrap(),
        (3u8.into(), 3u8.into())
    );
    let child = journal.checkpoint();
    journal
        .set_ordinary_storage(CONTRACT, FIRST, 4u8.into())
        .unwrap();
    journal.revert_checkpoint(child).unwrap();
    assert_eq!(
        journal.ordinary_storage(CONTRACT, FIRST).unwrap(),
        (3u8.into(), 3u8.into())
    );
    let settled = journal.settle_transaction().unwrap();
    target.apply(settled, &|| true).unwrap();
    assert_eq!(
        target.dashboard_diff(&|| true).unwrap().1["accounts"],
        json!([])
    );
}

#[test]
fn reverting_target_keeps_sender_nonce_and_fee_and_credits_author_once() {
    let code = vec![0x60, 0x00, 0x60, 0x00, 0xfd];
    let mut parent = Parent::default();
    parent
        .accounts
        .insert(SENDER, account(7, 100_000, None, &[]));
    let contract = account(1, 0, None, &code);
    parent
        .code
        .insert(contract.account.code_hash.unwrap(), code);
    parent.accounts.insert(CONTRACT, contract);
    let prefix = DashboardState::new(&parent);
    let mut target = prefix.dashboard_diff_baseline();
    let mut journal = target.journal(CorrectionStage::Historical);
    let block = ExecutionBlockContext {
        period: FinalChainBlockNumber::new(1),
        author: AUTHOR,
        timestamp: 1,
        gas_limit: FinalChainGas::new(100_000),
        chain_id: 1,
        difficulty: BigUint::default(),
    };
    let transaction = ExecutionTransaction {
        position: 0.into(),
        hash: [0; 32],
        sender: SENDER,
        receiver: Some(CONTRACT),
        nonce: 7.into(),
        gas_price: ExecutionGasPrice::new(2u8.into()),
        gas_limit: FinalChainGas::new(40_000),
        value: ExecutionValue::new(13u8.into()),
        input: Vec::new(),
        canonical_rlp: None,
        kind: ExecutionTransactionKind::Call,
    };
    let TransactionExecutionResult::Executed(result) = execute_top_level_call(
        &mut journal,
        &parent,
        &parent,
        &block,
        &transaction,
        EnvelopeRules { cornus: true },
        ExecutionProfile::new(false),
    )
    .unwrap() else {
        panic!("expected an executed revert")
    };
    assert_eq!(result.gas_used.as_u64(), 21_006);
    let settled = journal.settle_transaction().unwrap();
    target.apply(settled, &|| true).unwrap();
    target
        .credit_fee(
            AUTHOR,
            transaction.gas_price.value(),
            result.gas_used.as_u64(),
            CorrectionStage::Historical,
            &|| true,
        )
        .unwrap();
    let diff = target.dashboard_diff(&|| true).unwrap().1;
    assert_eq!(
        diff["accounts"],
        json!([
            {
                "address": hex(&SENDER),
                "before": { "status": "present", "nonce": "7", "balance_wei": "100000", "code_hash": null },
                "after": { "status": "present", "nonce": "8", "balance_wei": "57988", "code_hash": null },
                "storage": [],
            },
            {
                "address": hex(&AUTHOR),
                "before": { "status": "absent" },
                "after": { "status": "present", "nonce": "0", "balance_wei": "42012", "code_hash": null },
                "storage": [],
            }
        ])
    );
}

#[test]
fn deletion_with_unenumerated_storage_is_unsupported() {
    let mut parent = Parent::default();
    parent
        .accounts
        .insert(CONTRACT, account(1, 10, Some([9; 32]), &[]));
    let prefix = DashboardState::new(&parent);
    let mut target = prefix.dashboard_diff_baseline();
    let mut journal = target.journal(CorrectionStage::Historical);
    journal.selfdestruct(CONTRACT, AUTHOR).unwrap();
    let settled = journal.settle_transaction().unwrap();
    assert!(matches!(
        target.apply(settled, &|| true),
        Err(DashboardStateError::Unsupported)
    ));
}

#[test]
fn account_sides_include_creation_and_deletion_without_storage() {
    let mut parent = Parent::default();
    parent.accounts.insert(CONTRACT, account(1, 10, None, &[]));
    let prefix = DashboardState::new(&parent);
    let mut target = prefix.dashboard_diff_baseline();
    let mut journal = target.journal(CorrectionStage::Historical);
    journal.selfdestruct(CONTRACT, AUTHOR).unwrap();
    journal.set_code(AUTHOR, vec![0x00]).unwrap();
    let settled = journal.settle_transaction().unwrap();
    target.apply(settled, &|| true).unwrap();

    let diff = target.dashboard_diff(&|| true).unwrap().1;
    assert_eq!(diff["accounts"][0]["before"], json!({ "status": "absent" }));
    assert_eq!(
        diff["accounts"][0]["after"]["code_hash"],
        hex(&rustaxa_types::keccak256(&[0x00]).0)
    );
    assert_eq!(diff["accounts"][1]["before"]["balance_wei"], "10");
    assert_eq!(diff["accounts"][1]["after"], json!({ "status": "absent" }));
    let next = target.journal(CorrectionStage::Historical);
    assert_eq!(next.account_code(AUTHOR).unwrap(), vec![0x00]);
    assert!(!next.account(CONTRACT).unwrap().exists);
}

#[test]
fn diff_reports_verified_rows_and_counts_truncation() {
    let mut parent = Parent::default();
    parent.accounts.insert(CONTRACT, account(1, 0, None, &[]));
    let prefix = DashboardState::new(&parent);
    let mut target = prefix.dashboard_diff_baseline();
    let mut journal = target.journal(CorrectionStage::Historical);
    for index in 0..MAX_DIFF_ROWS + 1 {
        let mut key = [0; 32];
        key[24..].copy_from_slice(&(index as u64).to_be_bytes());
        journal
            .set_ordinary_storage(CONTRACT, ConcreteStorageKey(key), 1u8.into())
            .unwrap();
    }
    let settled = journal.settle_transaction().unwrap();
    target.apply(settled, &|| true).unwrap();
    let (status, diff) = target.dashboard_diff(&|| true).unwrap();
    assert_eq!(status, ReplayStatus::Truncated);
    assert_eq!(diff["omitted"], 2);
    assert_eq!(
        diff["accounts"][0]["storage"].as_array().unwrap().len(),
        MAX_DIFF_ROWS - 1
    );
    assert!(matches!(
        target.dashboard_diff(&|| false),
        Err(DashboardStateError::Cancelled)
    ));
}
