use std::cell::Cell;

#[derive(Clone, Copy)]
struct Observation {
    scalar: bool,
    reused: u64,
}

thread_local! {
    static CURRENT: Cell<Option<Observation>> = const { Cell::new(None) };
}

pub(crate) fn scalar() -> bool {
    CURRENT.get().is_some_and(|observation| observation.scalar)
}

pub(crate) fn record_reuse(reused: u64) {
    if let Some(mut observation) = CURRENT.get() {
        observation.reused += reused;
        CURRENT.set(Some(observation));
    }
}

pub(crate) fn prepare<T>(scalar: bool, prepare: impl FnOnce() -> T) -> (T, u64) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            CURRENT.set(None);
        }
    }
    assert!(CURRENT.get().is_none());
    CURRENT.set(Some(Observation { scalar, reused: 0 }));
    let _reset = Reset;
    let result = prepare();
    (result, CURRENT.get().unwrap().reused)
}

type AccountRow = rustaxa_consensus::concrete_state_projection::FinalChainConcreteAccountProjection;

#[derive(Debug)]
pub(crate) struct IntermediateFault {
    pub(crate) after: [u8; 32],
    pub(crate) address: [u8; 20],
    pub(crate) substitute: bool,
    pub(crate) reached: bool,
    pub(crate) stage_absent: bool,
    pub(crate) rows: Vec<Vec<AccountRow>>,
}

thread_local! {
    static INTERMEDIATE_FAULT: std::cell::RefCell<Option<IntermediateFault>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn with_intermediate_fault<T>(
    after: [u8; 32],
    address: [u8; 20],
    substitute: bool,
    run: impl FnOnce() -> T,
) -> (T, IntermediateFault) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            INTERMEDIATE_FAULT.with_borrow_mut(|slot| *slot = None);
        }
    }
    INTERMEDIATE_FAULT.with_borrow_mut(|slot| {
        assert!(slot.is_none());
        *slot = Some(IntermediateFault {
            after,
            address,
            substitute,
            reached: false,
            stage_absent: false,
            rows: Vec::new(),
        });
    });
    let _reset = Reset;
    let result = run();
    (
        result,
        INTERMEDIATE_FAULT.with_borrow_mut(|slot| slot.take().unwrap()),
    )
}

pub(super) fn edit_intermediate_version(
    hash: [u8; 32],
    overlay: bool,
    builder: &mut rustaxa_storage::ConcreteTransitionBuilder<'_>,
) {
    INTERMEDIATE_FAULT.with_borrow_mut(|slot| {
        let Some(fault) = slot.as_mut().filter(|fault| fault.after == hash) else {
            return;
        };
        fault.reached = true;
        if overlay {
            fault.stage_absent = !builder.integration_has_prepared_phase();
        } else if fault.substitute {
            builder.integration_replace_prepared_account_version(fault.address, |original| {
                let account = rlp::Rlp::new(original);
                assert_eq!(account.item_count().unwrap(), 5);
                assert!(account.at(3).unwrap().data().unwrap().is_empty());
                let mut replacement = rlp::RlpStream::new_list(5);
                let empty_hash = rustaxa_types::keccak256(&[]).0;
                for index in 0..5 {
                    if index == 3 {
                        replacement.append(&empty_hash.as_slice());
                    } else {
                        replacement.append_raw(account.at(index).unwrap().as_raw(), 1);
                    }
                }
                replacement.out().to_vec()
            });
        } else {
            builder.integration_remove_prepared_account_version(fault.address);
        }
    });
}

pub(super) fn save_intermediate_effect(
    effect: &rustaxa_consensus::concrete_state_projection::FinalChainConcreteTransactionEffect,
) {
    INTERMEDIATE_FAULT.with_borrow_mut(|slot| {
        if let Some(fault) = slot {
            fault.rows.push(effect.accounts.clone());
        }
    });
}
