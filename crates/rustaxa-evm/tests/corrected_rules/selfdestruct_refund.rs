//! Corrected SELFDESTRUCT eligibility, balance and refund behavior.

use super::*;

fn selfdestruct_code(beneficiary: [u8; 20]) -> Vec<u8> {
    let mut code = vec![0x73];
    code.extend(beneficiary);
    code.push(0xff);
    code
}

fn selfdestruct_reader(parent: Vec<u8>, beneficiary: [u8; 20]) -> Reader {
    let mut reader = Reader::funded();
    reader.add_code(PARENT, parent);
    reader.add_code(CHILD, selfdestruct_code(beneficiary));
    reader.accounts.get_mut(&CHILD).unwrap().balance =
        ConcreteAccountBalance::new(BigUint::from(7_u8));
    if beneficiary != CHILD {
        let mut account = reader.accounts[&CHILD].clone();
        account.balance = ConcreteAccountBalance::default();
        account.code_hash = None;
        account.code_size = 0;
        reader.accounts.insert(beneficiary, account);
    }
    reader
}

#[test]
fn refund_stage_grants_one_refund_per_account_and_preserves_the_existing_cap() {
    let beneficiary = [0x77; 20];
    let mut parent = vec![0x5b; 30_000];
    parent.extend(call(CHILD, 0xf1));
    parent.extend(call(CHILD, 0xf1));
    parent.push(0);
    for stage in [
        CorrectionStage::Historical,
        CorrectionStage::TransientRollback,
        CorrectionStage::SingleSelfDestructRefund,
        CorrectionStage::CheckedReturnDataCopy,
        CorrectionStage::BoundedFalconAbi,
        CorrectionStage::SlashingHardError,
    ] {
        let mut journal = ExecutionJournal::new_with_correction_stage(
            selfdestruct_reader(parent.clone(), beneficiary),
            stage,
        );
        let result = execute(&mut journal, &transaction(false), InstructionPhase::Cacti);
        assert_eq!(result.status, CodeExecutionStatus::Success);
        // Intrinsic 21000 + 30000 JUMPDEST + 2*(7 PUSH*3 + CALL700 + POP2)
        // + one-word memory3 + 2*(PUSH20*3 + SELFDESTRUCT5000).
        let spent = 62_455;
        let refund = if matches!(
            stage,
            CorrectionStage::SingleSelfDestructRefund
                | CorrectionStage::CheckedReturnDataCopy
                | CorrectionStage::BoundedFalconAbi
                | CorrectionStage::SlashingHardError
        ) {
            24_000
        } else {
            48_000
        };
        assert_eq!(journal.refund(), refund);
        assert_eq!(result.refund_applied.as_u64(), refund.min(spent / 2));
        assert_eq!(result.gas_used.as_u64(), spent - refund.min(spent / 2));
        assert_eq!(
            journal.account(beneficiary).unwrap().balance.value(),
            &num_bigint::BigInt::from(7)
        );
        let settled = journal.settle_transaction().unwrap();
        assert!(
            settled
                .writes
                .accounts
                .iter()
                .any(|write| write.address == CHILD
                    && matches!(
                        write.operation,
                        rustaxa_evm::journal::JournalAccountOperation::Delete
                    ))
        );
        assert_eq!(journal.refund(), 0);
    }
}

#[test]
fn refund_stage_keeps_distinct_account_eligibility_and_self_beneficiary_rules() {
    for self_beneficiary in [false, true] {
        let beneficiary = if self_beneficiary { CHILD } else { [0x77; 20] };
        let mut parent = call(CHILD, 0xf1);
        parent.extend(call(if self_beneficiary { CHILD } else { SIBLING }, 0xf1));
        let mut reader = selfdestruct_reader(parent, beneficiary);
        if !self_beneficiary {
            reader.add_code(SIBLING, selfdestruct_code(beneficiary));
            reader.accounts.get_mut(&SIBLING).unwrap().balance =
                ConcreteAccountBalance::new(BigUint::from(7_u8));
        }
        let mut journal = ExecutionJournal::new_with_correction_stage(
            reader,
            CorrectionStage::SingleSelfDestructRefund,
        );
        assert_eq!(
            execute(&mut journal, &transaction(false), InstructionPhase::Cacti).status,
            CodeExecutionStatus::Success
        );
        assert_eq!(
            journal.refund(),
            if self_beneficiary { 24_000 } else { 48_000 }
        );
        assert_eq!(
            journal.account(CHILD).unwrap().balance.value(),
            &num_bigint::BigInt::default()
        );
        if !self_beneficiary {
            assert_eq!(
                journal.account(beneficiary).unwrap().balance.value(),
                &num_bigint::BigInt::from(14)
            );
        }
    }
}

#[test]
fn refund_stage_restores_eligibility_balance_and_refund_after_parent_revert() {
    let beneficiary = [0x77; 20];
    let mut parent = call(SIBLING, 0xf1);
    parent.extend(call(CHILD, 0xf1));
    let mut middle = call(CHILD, 0xf1);
    middle.extend(store(3, 0xb4));
    middle.extend([0x60, 0, 0x60, 0, 0xfd]);
    let mut reader = selfdestruct_reader(parent, beneficiary);
    reader.add_code(SIBLING, middle);
    let mut journal = ExecutionJournal::new_with_correction_stage(
        reader,
        CorrectionStage::SingleSelfDestructRefund,
    );
    assert_eq!(
        execute(&mut journal, &transaction(false), InstructionPhase::Cacti).status,
        CodeExecutionStatus::Success
    );
    assert_eq!(journal.refund(), 24_000);
    assert_eq!(journal.transient_storage(SIBLING, slot_one()), ZERO);
    assert_eq!(
        journal.account(beneficiary).unwrap().balance.value(),
        &num_bigint::BigInt::from(7)
    );
    assert_eq!(
        journal.account(CHILD).unwrap().balance.value(),
        &num_bigint::BigInt::default()
    );
}

#[test]
fn refund_stage_static_and_unfunded_destruction_leave_no_effects() {
    for opcode in [0xf1, 0xfa] {
        let beneficiary = [0x77; 20];
        let mut parent = call(CHILD, opcode);
        if opcode == 0xf1 {
            let length = parent.len();
            parent[length - 5..length - 2].copy_from_slice(&[0, 0x13, 0x8a]); // 5002 gas.
        }
        let mut reader = selfdestruct_reader(parent, beneficiary);
        reader.accounts.remove(&beneficiary);
        let mut journal = ExecutionJournal::new_with_correction_stage(
            reader,
            CorrectionStage::SingleSelfDestructRefund,
        );
        assert_eq!(
            execute(&mut journal, &transaction(false), InstructionPhase::Cacti).status,
            CodeExecutionStatus::Success
        );
        assert_eq!(journal.refund(), 0);
        assert_eq!(
            journal.account(CHILD).unwrap().balance.value(),
            &num_bigint::BigInt::from(7)
        );
        assert!(!journal.account(beneficiary).unwrap().exists);
        assert!(
            !journal
                .settle_transaction()
                .unwrap()
                .writes
                .accounts
                .iter()
                .any(|write| write.address == beneficiary || write.address == CHILD)
        );
    }
}

#[test]
fn refund_stage_preserves_zero_and_signed_balance_rules() {
    for balance in [0, -7] {
        let beneficiary = [0x77; 20];
        let mut parent = call(CHILD, 0xf1);
        parent.extend(call(CHILD, 0xf1));
        if balance < 0 {
            parent.extend([0x60, 0, 0x60, 0, 0xfd]);
        }
        let mut journal = ExecutionJournal::new_with_correction_stage(
            selfdestruct_reader(parent, beneficiary),
            CorrectionStage::SingleSelfDestructRefund,
        );
        journal
            .set_balance(
                CHILD,
                rustaxa_evm::contracts::ExecutionBalance::new(num_bigint::BigInt::from(balance)),
            )
            .unwrap();
        let result = execute(&mut journal, &transaction(false), InstructionPhase::Cacti);
        if balance < 0 {
            assert_eq!(
                result.status,
                CodeExecutionStatus::Failure(CodeExecutionError::Revert)
            );
            assert_eq!(journal.refund(), 0);
            assert_eq!(
                journal.account(CHILD).unwrap().balance.value(),
                &num_bigint::BigInt::from(-7)
            );
        } else {
            assert_eq!(result.status, CodeExecutionStatus::Success);
            assert_eq!(journal.refund(), 24_000);
            assert_eq!(
                journal.account(CHILD).unwrap().balance.value(),
                &num_bigint::BigInt::default()
            );
        }
        assert_eq!(
            journal.account(beneficiary).unwrap().balance.value(),
            &num_bigint::BigInt::default()
        );
    }
}
