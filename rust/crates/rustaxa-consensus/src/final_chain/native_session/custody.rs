//! Ordered raw serialization for the first staged DPoS custody mutations.
//!
//! The semantic transition reuses FinalChain's existing delegate and V1/V2
//! undelegation, confirmation, and cancellation kernels. This module
//! independently emits the pinned Go storage-wrapper call order from the
//! semantic state before and after that transition. Aggregate vote and
//! delegated-amount rows remain deferred to
//! [`FinalChainNativeSession::finish_rewards`]. V1/V2 confirmation
//! rewrites a surviving validator only once the immutable FinalChain Ficus
//! boundary is active, matching the reference's conditional storage call. The
//! surviving pre-Ficus confirmation authenticates the consumed row while
//! preserving its retained counter and row shape. CF1 records count divergence
//! and complete authenticated shape provenance separately. Owned uint16
//! insertion wraps; confirmation/cancellation decrement only when positive.
//! Old snapshots without that provenance retain their prior bounded scope.

use super::account::StagedDposAccountPort;
use super::raw::FinalChainNativeRawTrace;
use super::*;
use crate::dpos_reward_graph::{Node, NodeKey};
use std::collections::BTreeMap;

mod redelegate;

#[cfg(test)]
#[path = "custody/redelegate_reference_tests.rs"]
mod redelegate_reference_tests;

mod principal;
mod queue;
mod rows;
mod trace;

use queue::{create_v1_queue, create_v2_queue};
use rows::{
    delegation, last_v2_id_key, undelegation_ids_prefix, undelegation_v1_validators_prefix,
    undelegation_v2_key, undelegation_validators_prefix,
};
pub(super) use rows::{
    delegation_key, delegator_validators_prefix, encode_delegation, encode_node, encode_rewards,
    encode_validator_info, iterable_count_key, iterable_item_key, iterable_position_key,
    put_rewards, reward_node_key, rewards_key, undelegation_v1_key, validator_info_key,
    validator_key, validator_owner_key, validator_vrf_key,
};
use trace::remove_iterable;
pub(super) use trace::{ExpectedRaw, NodeTrace, checked_put, create_iterable};

impl FinalChainNativeSession<'_> {
    pub(super) fn invoke_selected_custody(
        &mut self,
        transaction: DposTransaction,
        quote: FinalChainNativeGasQuote,
        state: &dyn FinalChainNativeStateRead,
    ) -> std::result::Result<FinalChainNativeInvocationResult, FinalChainNativeSessionError> {
        if matches!(transaction, DposTransaction::Redelegate { .. }) {
            return self.invoke_redelegate(transaction, quote, state);
        }
        if !self.final_chain.magnolia_active(self.pending_period)
            && !matches!(&transaction, DposTransaction::ConfirmUndelegate { .. })
            && !(matches!(&transaction, DposTransaction::Delegate { .. })
                && self.dpos_state.has_complete_validator_shapes())
        {
            return Err(FinalChainNativeSessionError::CustodyScopeUnsupported);
        }

        let before = self.dpos_state.clone();
        let mut next = before.clone();
        let mut accounts = StagedDposAccountPort::from_state(state);
        let outcome = match transaction.clone() {
            DposTransaction::Delegate {
                delegator,
                validator,
                amount,
            } => self.final_chain.apply_dpos_delegate(
                &mut next,
                &mut accounts,
                delegator,
                validator,
                amount,
            ),
            DposTransaction::UndelegateV2 {
                delegator,
                validator,
                amount,
            } => self.final_chain.apply_dpos_undelegate_v2(
                &mut next,
                &mut accounts,
                delegator,
                validator,
                amount,
                self.pending_period,
            ),
            DposTransaction::Undelegate {
                delegator,
                validator,
                amount,
            } => self.final_chain.apply_dpos_undelegate(
                &mut next,
                &mut accounts,
                delegator,
                validator,
                amount,
                self.pending_period,
            ),
            DposTransaction::ConfirmUndelegate {
                delegator,
                validator,
            } => self.final_chain.apply_dpos_confirm_undelegate(
                &mut next,
                &mut accounts,
                delegator,
                validator,
                self.pending_period,
            ),
            DposTransaction::CancelUndelegate {
                delegator,
                validator,
            } => self.final_chain.apply_dpos_cancel_undelegate(
                &mut next,
                &mut accounts,
                delegator,
                validator,
            ),
            DposTransaction::ConfirmUndelegateV2 {
                delegator,
                validator,
                id,
            } => self.final_chain.apply_dpos_confirm_undelegate_v2(
                &mut next,
                &mut accounts,
                delegator,
                validator,
                id,
                self.pending_period,
            ),
            DposTransaction::CancelUndelegateV2 {
                delegator,
                validator,
                id,
            } => self.final_chain.apply_dpos_cancel_undelegate_v2(
                &mut next,
                &mut accounts,
                delegator,
                validator,
                id,
            ),
            _ => return Err(FinalChainNativeSessionError::UnsupportedOperation),
        }
        .map_err(map_kernel_error)?;

        let status = if outcome.status_code == 1 {
            FinalChainNativeStatus::Success
        } else {
            FinalChainNativeStatus::ContractFailure {
                error: outcome
                    .contract_error
                    .as_ref()
                    .map(DposContractError::legacy_message)
                    .unwrap_or_default(),
            }
        };
        let (account_mutations, raw_mutations) = if outcome.status_code == 1 {
            let mut trace = FinalChainNativeRawTrace::new(state);
            self.serialize_selected_custody(&transaction, &before, &next, &mut trace)?;
            self.dpos_state = next;
            (accounts.into_mutations(), trace.finish())
        } else {
            (Vec::new(), Vec::new())
        };

        Ok(FinalChainNativeInvocationResult::Completed(
            FinalChainNativeOutcome {
                status,
                gas_used: quote.required_gas,
                output: outcome.code_retval,
                account_mutations,
                raw_mutations,
                logs: outcome
                    .logs
                    .into_iter()
                    .map(|log| FinalChainCallLog {
                        address: log.address,
                        topics: log.topics,
                        data: log.data,
                    })
                    .collect(),
            },
        ))
    }

    #[cfg(test)]
    pub(super) fn serialize_legacy_setup_for_test(
        &self,
        transaction: &DposTransaction,
        before: &DposSnapshot,
        after: &DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        self.serialize_selected_custody(transaction, before, after, trace)
    }

    fn serialize_selected_custody(
        &self,
        transaction: &DposTransaction,
        before: &DposSnapshot,
        after: &DposSnapshot,
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> std::result::Result<(), FinalChainNativeSessionError> {
        match transaction {
            DposTransaction::Delegate {
                delegator,
                validator,
                ..
            } => self.serialize_delegate(*delegator, *validator, before, after, trace),
            DposTransaction::UndelegateV2 {
                delegator,
                validator,
                ..
            } => self.serialize_undelegate_v2(*delegator, *validator, before, after, trace),
            DposTransaction::Undelegate {
                delegator,
                validator,
                ..
            } => self.serialize_undelegate_v1(*delegator, *validator, before, after, trace),
            DposTransaction::ConfirmUndelegate {
                delegator,
                validator,
            } => self.serialize_confirm_v1(*delegator, *validator, before, after, trace),
            DposTransaction::CancelUndelegate {
                delegator,
                validator,
            } => self.serialize_cancel_v1(*delegator, *validator, before, after, trace),
            DposTransaction::ConfirmUndelegateV2 {
                delegator,
                validator,
                id,
            } => self.serialize_confirm_v2(*delegator, *validator, *id, before, after, trace),
            DposTransaction::CancelUndelegateV2 {
                delegator,
                validator,
                id,
            } => self.serialize_cancel_v2(*delegator, *validator, *id, before, after, trace),
            _ => Err(FinalChainNativeSessionError::UnsupportedOperation),
        }
    }
}

pub(super) fn map_kernel_error(error: anyhow::Error) -> FinalChainNativeSessionError {
    match error.downcast::<FinalChainNativeStateReadError>() {
        Ok(error) => FinalChainNativeSessionError::StateRead(error),
        Err(error) => FinalChainNativeSessionError::Domain(error.to_string()),
    }
}

fn domain(error: impl std::fmt::Display) -> FinalChainNativeSessionError {
    FinalChainNativeSessionError::Domain(error.to_string())
}

#[cfg(test)]
mod checked_put_probe_tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[derive(Debug, PartialEq, Eq)]
    enum Event {
        Read(bool, ConcreteRead<Vec<u8>>),
        Write,
    }
    struct Reader {
        result: std::result::Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError>,
        calls: Cell<usize>,
        events: RefCell<Vec<Event>>,
    }
    impl FinalChainNativeStateRead for Reader {
        fn raw_storage(
            &self,
            address: [u8; 20],
            key: &ConcreteStorageKey,
        ) -> std::result::Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
            assert_eq!(address, DPOS_CONTRACT_ADDRESS);
            assert_eq!(*key, ConcreteStorageKey([7; 32]));
            self.calls.set(self.calls.get() + 1);
            self.result.clone()
        }
        fn observe_stage(&self, event: FinalChainNativeStageEvent<'_>) {
            match event {
                FinalChainNativeStageEvent::RawRead {
                    address,
                    key,
                    value,
                    semantic,
                } => {
                    assert_eq!(address, DPOS_CONTRACT_ADDRESS);
                    assert_eq!(key, ConcreteStorageKey([7; 32]));
                    self.events
                        .borrow_mut()
                        .push(Event::Read(semantic, value.clone()));
                }
                FinalChainNativeStageEvent::RawWrite(_) => {
                    self.events.borrow_mut().push(Event::Write)
                }
                _ => panic!("unexpected stage event"),
            }
        }
    }
    #[test]
    fn checked_put_observes_both_actual_probes_and_overlay() {
        let reader = Reader {
            result: Ok(ConcreteRead::Present(vec![7])),
            calls: Cell::new(0),
            events: RefCell::new(Vec::new()),
        };
        let key = ConcreteStorageKey([7; 32]);
        let mut trace = FinalChainNativeRawTrace::new(&reader);
        checked_put(
            &mut trace,
            key,
            ExpectedRaw::Exact(vec![7]),
            vec![8],
            "first",
        )
        .unwrap();
        checked_put(
            &mut trace,
            key,
            ExpectedRaw::Exact(vec![8]),
            vec![9],
            "overlay",
        )
        .unwrap();
        assert_eq!(reader.calls.get(), 1);
        assert_eq!(trace.mutation_count(), 2);
        assert_eq!(
            *reader.events.borrow(),
            vec![
                Event::Read(false, ConcreteRead::Present(vec![7])),
                Event::Read(false, ConcreteRead::Present(vec![7])),
                Event::Write,
                Event::Read(false, ConcreteRead::Present(vec![8])),
                Event::Read(false, ConcreteRead::Present(vec![8])),
                Event::Write
            ]
        );
        assert!(matches!(
            checked_put(
                &mut trace,
                key,
                ExpectedRaw::Exact(vec![7]),
                vec![10],
                "wrong"
            ),
            Err(FinalChainNativeSessionError::RawIntegrity(_))
        ));
        assert_eq!(trace.mutation_count(), 2);
        assert_eq!(
            reader.events.borrow().last(),
            Some(&Event::Read(false, ConcreteRead::Present(vec![9])))
        );
    }
    #[test]
    fn checked_put_preserves_absent_tombstone_and_provider_error() {
        let key = ConcreteStorageKey([7; 32]);
        for row in [ConcreteRead::Absent, ConcreteRead::Tombstone] {
            let reader = Reader {
                result: Ok(row.clone()),
                calls: Cell::new(0),
                events: RefCell::new(Vec::new()),
            };
            let mut trace = FinalChainNativeRawTrace::new(&reader);
            checked_put(&mut trace, key, ExpectedRaw::Empty, vec![1], "empty").unwrap();
            assert_eq!(
                *reader.events.borrow(),
                vec![
                    Event::Read(false, row.clone()),
                    Event::Read(false, row),
                    Event::Write
                ]
            );
        }
        let reader = Reader {
            result: Err(FinalChainNativeStateReadError::Invariant(
                "unavailable".into(),
            )),
            calls: Cell::new(0),
            events: RefCell::new(Vec::new()),
        };
        let mut trace = FinalChainNativeRawTrace::new(&reader);
        assert!(matches!(
            checked_put(&mut trace, key, ExpectedRaw::Empty, vec![1], "error"),
            Err(FinalChainNativeSessionError::StateRead(_))
        ));
        assert_eq!(reader.calls.get(), 1);
        assert_eq!(trace.mutation_count(), 0);
        assert!(reader.events.borrow().is_empty());
    }
}
