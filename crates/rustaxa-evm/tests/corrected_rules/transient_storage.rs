//! Transient storage rollback and address scope across EVM frames.

use super::*;

#[test]
fn frame_rollback_and_address_scope_hold_for_all_call_kinds_and_aliases() {
    for phase in [
        InstructionPhase::Californicum,
        InstructionPhase::Ficus,
        InstructionPhase::Cacti,
    ] {
        let aliases: &[(u8, u8)] = if phase == InstructionPhase::Cacti {
            &[(0xb3, 0xb4), (0x5c, 0x5d)]
        } else {
            &[(0xb3, 0xb4)]
        };
        for &(load, write) in aliases {
            for opcode in [0xf1, 0xf2, 0xf4] {
                for revert in [false, true] {
                    let mut reader = Reader::funded();
                    let mut parent = store(1, write);
                    parent.extend(call(CHILD, opcode));
                    parent.extend(load_return(load));
                    let mut child = store(2, write);
                    child.extend(if revert {
                        vec![0x60, 0, 0x60, 0, 0xfd]
                    } else {
                        vec![0x00]
                    });
                    reader.add_code(PARENT, parent);
                    reader.add_code(CHILD, child);
                    let mut journal = ExecutionJournal::new_with_correction_stage(
                        reader,
                        CorrectionStage::TransientRollback,
                    );
                    let result = execute(&mut journal, &transaction(false), phase);
                    assert_eq!(result.status, CodeExecutionStatus::Success);
                    let expected = if opcode == 0xf1 || revert { 1 } else { 2 };
                    assert_eq!(result.output, word(expected));
                    assert_eq!(
                        journal.transient_storage(PARENT, slot_one()),
                        word(expected)
                    );
                    assert_eq!(
                        journal.transient_storage(CHILD, slot_one()),
                        if opcode == 0xf1 && !revert {
                            word(2)
                        } else {
                            ZERO
                        }
                    );
                    journal.settle_transaction().unwrap();
                    assert_eq!(journal.transient_storage(PARENT, slot_one()), ZERO);
                }
            }
        }
    }
}

#[test]
fn parent_revert_undoes_committed_delegate_write_and_sibling_sees_restored_value() {
    for parent_revert in [false, true] {
        let mut reader = Reader::funded();
        let mut parent = store(1, 0xb4);
        parent.extend(call(CHILD, 0xf4));
        parent.extend(call(SIBLING, 0xf4));
        parent.extend([0x60, 32, 0x60, 0, if parent_revert { 0xfd } else { 0xf3 }]);
        let mut child = store(2, 0xb4);
        child.extend(if parent_revert {
            vec![0]
        } else {
            vec![0x60, 0, 0x60, 0, 0xfd]
        });
        reader.add_code(PARENT, parent);
        reader.add_code(CHILD, child);
        reader.add_code(SIBLING, load_return(0xb3));
        let mut journal =
            ExecutionJournal::new_with_correction_stage(reader, CorrectionStage::TransientRollback);
        journal.set_transient_storage(PARENT, slot_one(), word(7));
        let result = execute(&mut journal, &transaction(false), InstructionPhase::Cacti);
        assert_eq!(result.output, word(if parent_revert { 2 } else { 1 }));
        assert_eq!(
            result.status,
            if parent_revert {
                CodeExecutionStatus::Failure(CodeExecutionError::Revert)
            } else {
                CodeExecutionStatus::Success
            }
        );
        assert_eq!(
            journal.transient_storage(PARENT, slot_one()),
            word(if parent_revert { 7 } else { 1 })
        );
        journal.settle_transaction().unwrap();
        assert_eq!(journal.transient_storage(PARENT, slot_one()), ZERO);
    }
}

#[test]
fn static_child_loads_but_cannot_store_transient_values() {
    for write in [false, true] {
        let mut reader = Reader::funded();
        let mut parent = call(CHILD, 0xfa);
        parent.extend([0x60, 32, 0x60, 0, 0xf3]);
        let child = if write {
            store(2, 0xb4)
        } else {
            load_return(0xb3)
        };
        reader.add_code(PARENT, parent);
        reader.add_code(CHILD, child);
        let mut journal =
            ExecutionJournal::new_with_correction_stage(reader, CorrectionStage::TransientRollback);
        journal.set_transient_storage(CHILD, slot_one(), word(7));
        let result = execute(&mut journal, &transaction(false), InstructionPhase::Cacti);
        assert_eq!(result.status, CodeExecutionStatus::Success);
        assert_eq!(result.output, if write { ZERO } else { word(7) });
        assert_eq!(journal.transient_storage(CHILD, slot_one()), word(7));
    }
}

#[test]
fn historical_defaults_keep_the_accepted_transient_lifetime() {
    assert_eq!(
        ExecutionProfile::default().correction_stage(),
        CorrectionStage::Historical
    );
    for p in [
        ExecutionProfile::new(false),
        ExecutionProfile::new(true),
        ExecutionProfile::for_phase(InstructionPhase::Ficus),
    ] {
        assert_eq!(p.correction_stage(), CorrectionStage::Historical);
    }
    let mut journal = ExecutionJournal::new(Reader::funded());
    let checkpoint = journal.checkpoint();
    journal.set_transient_storage(PARENT, KEY, [8; 32]);
    journal.revert_checkpoint(checkpoint).unwrap();
    assert_eq!(journal.transient_storage(PARENT, KEY), [8; 32]);
    journal.settle_transaction().unwrap();
    assert_eq!(journal.transient_storage(PARENT, KEY), ZERO);
}

#[test]
fn top_level_creation_restores_transient_state_on_failure_and_resets_on_settlement() {
    // CREATE(sender, nonce=1) uses the transaction nonce, encoded independently here.
    let mut rlp = rlp::RlpStream::new_list(2);
    rlp.append(&SENDER.as_slice());
    rlp.append(&1_u64);
    let hash = keccak256(rlp.out());
    let created: [u8; 20] = hash[12..].try_into().unwrap();
    for terminal in [0xf3, 0xfd, 0xfe] {
        let mut tx = transaction(true);
        tx.input = store(2, 0xb4);
        tx.input.extend([0x60, 0, 0x60, 0, terminal]);
        let mut journal = ExecutionJournal::new_with_correction_stage(
            Reader::funded(),
            CorrectionStage::TransientRollback,
        );
        journal.set_transient_storage(created, slot_one(), word(7));
        let result = execute(&mut journal, &tx, InstructionPhase::Cacti);
        assert_eq!(result.attempted_contract_address, Some(created));
        assert_eq!(
            result.status,
            match terminal {
                0xf3 => CodeExecutionStatus::Success,
                0xfd => CodeExecutionStatus::Failure(CodeExecutionError::Revert),
                _ => CodeExecutionStatus::Failure(CodeExecutionError::InvalidOpcode(0xfe)),
            }
        );
        assert_eq!(
            journal.transient_storage(created, slot_one()),
            word(if terminal == 0xf3 { 2 } else { 7 })
        );
        assert_eq!(journal.account(created).unwrap().exists, terminal == 0xf3);
        let settled = journal.settle_transaction().unwrap();
        assert!(settled.writes.ordinary_storage.is_empty());
        assert!(settled.writes.raw_storage.is_empty());
        assert_eq!(journal.transient_storage(created, slot_one()), ZERO);
        assert_eq!(
            journal.correction_stage(),
            CorrectionStage::TransientRollback
        );
    }
}

#[test]
fn reverted_create2_can_retry_without_retaining_the_first_initcode_write() {
    // Initcode returns the value seen before its write as REVERT data.
    let mut initcode = vec![0x60, 1, 0xb3, 0x60, 0, 0x52];
    initcode.extend(store(2, 0xb4));
    initcode.extend([0x60, 32, 0x60, 0, 0xfd]);
    let mut parent = vec![0x60, initcode.len() as u8, 0x60, 0, 0x60, 0, 0x39];
    for _ in 0..2 {
        parent.extend([
            0x60,
            0,
            0x60,
            initcode.len() as u8,
            0x60,
            0,
            0x60,
            0,
            0xf5,
            0x50,
        ]);
    }
    parent.extend([0x60, 32, 0x60, 0, 0x60, 0, 0x3e, 0x60, 32, 0x60, 0, 0xf3]);
    parent[3] = parent.len() as u8;
    parent.extend(&initcode);
    let mut preimage = vec![0xff];
    preimage.extend(PARENT);
    preimage.extend(ZERO);
    preimage.extend(keccak256(&initcode));
    let hash = keccak256(preimage);
    let created: [u8; 20] = hash[12..].try_into().unwrap();
    let mut reader = Reader::funded();
    reader.add_code(PARENT, parent);
    let mut journal =
        ExecutionJournal::new_with_correction_stage(reader, CorrectionStage::TransientRollback);
    let result = execute(&mut journal, &transaction(false), InstructionPhase::Cacti);
    assert_eq!(result.status, CodeExecutionStatus::Success);
    assert_eq!(result.output, ZERO);
    assert_eq!(journal.transient_storage(created, slot_one()), ZERO);
    assert!(!journal.account(created).unwrap().exists);
}

#[test]
fn both_cacti_aliases_share_one_transient_slot() {
    for (write, load) in [(0xb4, 0x5c), (0x5d, 0xb3)] {
        let mut code = store(3, write);
        code.extend(load_return(load));
        let mut reader = Reader::funded();
        reader.add_code(PARENT, code);
        let mut journal =
            ExecutionJournal::new_with_correction_stage(reader, CorrectionStage::TransientRollback);
        assert_eq!(
            execute(&mut journal, &transaction(false), InstructionPhase::Cacti).output,
            word(3)
        );
        journal.settle_transaction().unwrap();
        assert_eq!(journal.transient_storage(PARENT, slot_one()), ZERO);
    }
}

#[test]
fn next_transaction_reads_zero_after_success_or_failure_settlement() {
    for terminal in [0xf3, 0xfd, 0xfe] {
        let mut code = vec![0x60, 1, 0xb3, 0x60, 0, 0x52];
        code.extend(store(3, 0xb4));
        code.extend([0x60, 32, 0x60, 0, terminal]);
        let mut reader = Reader::funded();
        reader.add_code(PARENT, code);
        let mut journal =
            ExecutionJournal::new_with_correction_stage(reader, CorrectionStage::TransientRollback);
        for nonce in [1, 2] {
            let mut tx = transaction(false);
            tx.nonce = FinalChainNonce::from_u64(nonce);
            let result = execute(&mut journal, &tx, InstructionPhase::Cacti);
            assert_eq!(
                result.status,
                match terminal {
                    0xf3 => CodeExecutionStatus::Success,
                    0xfd => CodeExecutionStatus::Failure(CodeExecutionError::Revert),
                    _ => CodeExecutionStatus::Failure(CodeExecutionError::InvalidOpcode(0xfe)),
                }
            );
            assert_eq!(
                result.output,
                if terminal == 0xfe {
                    Vec::new()
                } else {
                    ZERO.to_vec()
                }
            );
            assert_eq!(
                journal.transient_storage(PARENT, slot_one()),
                if terminal == 0xf3 { word(3) } else { ZERO }
            );
            journal.settle_transaction().unwrap();
            assert_eq!(journal.transient_storage(PARENT, slot_one()), ZERO);
        }
    }
}

#[test]
fn direct_corrected_trace_uses_the_same_rollback_and_result_as_execution() {
    for terminal in [0xf3, 0xfd] {
        let mut code = store(3, 0xb4);
        code.extend(load_return(0xb3));
        *code.last_mut().unwrap() = terminal;
        let mut reader = Reader::funded();
        reader.add_code(PARENT, code);
        let mut plain = ExecutionJournal::new_with_correction_stage(
            reader.clone(),
            CorrectionStage::TransientRollback,
        );
        let mut traced =
            ExecutionJournal::new_with_correction_stage(reader, CorrectionStage::TransientRollback);
        plain.set_transient_storage(PARENT, slot_one(), word(7));
        traced.set_transient_storage(PARENT, slot_one(), word(7));
        let expected = execute(&mut plain, &transaction(false), InstructionPhase::Cacti);
        let mut observer = TraceCollector::default();
        let result = execute_top_level_call_with_trace(
            &mut traced,
            &NoExternal,
            &NoExternal,
            &block(),
            &transaction(false),
            RULES,
            profile(CorrectionStage::TransientRollback, InstructionPhase::Cacti),
            &mut observer,
        )
        .unwrap();
        assert_eq!(result, TransactionExecutionResult::Executed(expected));
        assert!(!observer.events().is_empty());
        assert_eq!(
            traced.transient_storage(PARENT, slot_one()),
            word(if terminal == 0xf3 { 3 } else { 7 })
        );
        assert_eq!(
            plain.settle_transaction().unwrap(),
            traced.settle_transaction().unwrap()
        );
    }
}
