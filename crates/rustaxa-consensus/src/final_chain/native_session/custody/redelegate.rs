//! Authenticate the stored delegation and reward records before applying a redelegation.
//!
//! Admission checks gas, call depth and value before decoding the arguments.
//! Invocation checks the source and destination against the raw storage trace.
//! A full transfer can remove a membership. In that case, insertion must use
//! the membership order after removal. Serialize the source before the destination.
//!
//! The accepted cases depend on the reward nodes, delegator order and fork rules.
//! See `current` for an existing source node, `source_last` for the block-one
//! membership case and `rewarded` for partial transfers with source rewards.
//! A supported zero-reward case does not imply support for the same transfer
//! with rewards. Unsupported cases fail before the session accepts the changes.

use super::*;

mod current;
mod invoke;
mod rewarded;
mod source_last;

impl FinalChainNativeSession<'_> {
    /// Quote gas without reading storage. The prepared call records any
    /// admission or decoding failure for invocation.
    pub(in crate::final_chain::native_session) fn prepare_redelegate(
        &mut self,
        request: &FinalChainNativeRequest,
    ) -> Result<FinalChainNativeGasQuote, FinalChainNativeSessionError> {
        let selector = DposTransaction::MalformedMutation {
            selector: DPOS_REDELEGATE_SELECTOR,
        };
        let admission = self
            .final_chain
            .native_invocation_admission(
                &selector,
                request.period,
                request.depth,
                request.value.value(),
                request.supplied_gas,
                None,
            )
            .map_err(|error| {
                self.aborted = true;
                map_kernel_error(error)
            })?;
        let quote = FinalChainNativeGasQuote {
            invocation: request.id,
            required_gas: admission.required_gas,
        };
        let kind = if let Some(failure) = admission.failure {
            use super::super::super::native_admission::NativeAdmissionFailure as Failure;
            match failure {
                Failure::InsufficientGas => PreparedKind::InsufficientGas,
                Failure::NestedBeforeFix => PreparedKind::NestedCallRejected,
                Failure::NonPayable => PreparedKind::NonPayable,
            }
        } else {
            match decode_redelegate(&request.input, request.caller) {
                Ok(transaction) => PreparedKind::SelectedCustody(transaction),
                Err(error) => PreparedKind::AbiFailure(error),
            }
        };
        self.prepared = Some(PreparedCall {
            request: request.clone(),
            quote,
            kind,
        });
        Ok(quote)
    }

    fn authenticate_redelegate_validator(
        &self,
        validator: [u8; 20],
        trace: &mut FinalChainNativeRawTrace<'_>,
    ) -> Result<(), FinalChainNativeSessionError> {
        let expected = if self.dpos_state.total_stakes.contains_key(&validator) {
            ExpectedRaw::OneOf(self.validator_input_encodings(&self.dpos_state, validator)?)
        } else {
            ExpectedRaw::Empty
        };
        authenticate(
            trace,
            validator_key(validator),
            expected,
            "redelegation validator",
        )
    }
}

/// Fixed-width Go ABI unpack: declaration order, dirty address high bytes and
/// trailing bytes are accepted. Length errors identify the first missing word.
fn decode_redelegate(input: &[u8], delegator: [u8; 20]) -> Result<DposTransaction, String> {
    let data = input
        .get(4..)
        .ok_or_else(|| "redelegation selector is absent".to_owned())?;
    let word = |offset: usize| {
        data.get(offset..offset + 32).ok_or_else(|| {
            format!(
                "abi: cannot marshal in to go type: length insufficient {} require {}",
                data.len(),
                offset + 32,
            )
        })
    };
    let from = word(0)?[12..]
        .try_into()
        .expect("ABI address has twenty bytes");
    let to = word(32)?[12..]
        .try_into()
        .expect("ABI address has twenty bytes");
    let amount = word(64)?.to_vec();
    Ok(DposTransaction::Redelegate {
        delegator,
        from,
        to,
        amount,
    })
}

fn authenticate(
    trace: &mut FinalChainNativeRawTrace<'_>,
    key: ConcreteStorageKey,
    expected: ExpectedRaw,
    label: &str,
) -> Result<(), FinalChainNativeSessionError> {
    if !expected.matches(&trace.current(DPOS_CONTRACT_ADDRESS, key)?) {
        return Err(FinalChainNativeSessionError::RawIntegrity(format!(
            "{label} raw/domain facts disagree"
        )));
    }
    Ok(())
}

fn authenticate_delegation(
    snapshot: &DposSnapshot,
    validator: [u8; 20],
    delegator: [u8; 20],
    trace: &mut FinalChainNativeRawTrace<'_>,
) -> Result<(), FinalChainNativeSessionError> {
    let expected = if delegation(snapshot, validator, delegator).is_some() {
        ExpectedRaw::Exact(encode_delegation(snapshot, validator, delegator)?)
    } else {
        ExpectedRaw::Empty
    };
    authenticate(
        trace,
        delegation_key(validator, delegator),
        expected,
        "redelegation delegation",
    )
}

fn authenticate_reward_scope(
    snapshot: &DposSnapshot,
    validator: [u8; 20],
    delegator: [u8; 20],
    trace: &mut FinalChainNativeRawTrace<'_>,
) -> Result<(), FinalChainNativeSessionError> {
    authenticate_reward_graph(snapshot, validator, delegator, trace, true)
}

fn authenticate_reward_graph(
    snapshot: &DposSnapshot,
    validator: [u8; 20],
    delegator: [u8; 20],
    trace: &mut FinalChainNativeRawTrace<'_>,
    zero_only: bool,
) -> Result<(), FinalChainNativeSessionError> {
    let graph = &snapshot.reward_reference_graph;
    let current = graph.current_block().map_err(domain)?;
    let head = graph.read_validator_head(&validator).map_err(domain)?;
    let cursor = if delegation(snapshot, validator, delegator).is_some() {
        Some(graph.read_cursor(&validator, &delegator).map_err(domain)?)
    } else {
        // Absence requires complete provenance and both semantic cursor views.
        // The physical cursor block is part of the authenticated delegation row.
        match graph.read_cursor(&validator, &delegator) {
            Err(DposRewardGraphError::MissingCursor {
                validator: missing_validator,
                delegator: missing_delegator,
            }) if missing_validator == validator && missing_delegator == delegator => {}
            Ok(_) => {
                return Err(FinalChainNativeSessionError::RawIntegrity(
                    "absent redelegation destination has a graph cursor".to_owned(),
                ));
            }
            Err(error) => return Err(domain(error)),
        }
        if snapshot
            .delegation_reward_cursors
            .get(&validator)
            .is_some_and(|rows| rows.contains_key(&delegator))
        {
            return Err(FinalChainNativeSessionError::RawIntegrity(
                "absent redelegation destination has a reward cursor".to_owned(),
            ));
        }
        None
    };
    let nodes = NodeTrace::new(snapshot)?;
    // A checkpoint creation consumes the old head; both source and existing
    // destination delegation consume their cursor; a new destination has none.
    // Shared nodes need two refs.
    let mut decrements = BTreeMap::<u64, u32>::new();
    if !nodes.contains(validator, current) {
        *decrements.entry(head).or_default() += 1;
    }
    if let Some(cursor) = cursor {
        *decrements.entry(cursor).or_default() += 1;
    }
    for block in std::iter::once(head)
        .chain(cursor)
        .chain(std::iter::once(current))
    {
        let node = nodes.nodes.get(&NodeKey { validator, block });
        let expected = node
            .map(|node| ExpectedRaw::Exact(encode_node(node)))
            .unwrap_or(ExpectedRaw::Empty);
        authenticate(
            trace,
            reward_node_key(validator, block),
            expected,
            "redelegation reward node",
        )?;
        if block != current && node.is_none() {
            return Err(domain("redelegation reward reference is absent"));
        }
        if let Some(node) = node {
            if node.count < decrements.get(&block).copied().unwrap_or_default() {
                return Err(FinalChainNativeSessionError::RawIntegrity(
                    "redelegation reward node count is insufficient".to_owned(),
                ));
            }
            if zero_only && node.reward_per_stake != DposRewardIndex::zero() {
                return Err(FinalChainNativeSessionError::CustodyScopeUnsupported);
            }
        }
    }
    if zero_only
        && (snapshot
            .delegator_rewards
            .get(&validator)
            .is_some_and(|value| !value.is_zero())
            || snapshot
                .commission_rewards
                .get(&validator)
                .is_some_and(|value| !value.is_zero())
            || snapshot
                .validator_reward_per_stake
                .get(&validator)
                .is_some_and(|value| value.index != DposRewardIndex::zero())
            || snapshot
                .delegation_reward_cursors
                .get(&validator)
                .and_then(|rows| rows.get(&delegator))
                .is_some_and(|value| value.index != DposRewardIndex::zero()))
    {
        return Err(FinalChainNativeSessionError::CustodyScopeUnsupported);
    }
    Ok(())
}

fn authenticate_membership(
    order: &[[u8; 20]],
    expected: &[[u8; 20]],
    prefix: &[u8],
    item: [u8; 20],
    trace: &mut FinalChainNativeRawTrace<'_>,
) -> Result<(), FinalChainNativeSessionError> {
    let ordered = order
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    if ordered.len() != order.len() || ordered != expected.iter().copied().collect() {
        return Err(FinalChainNativeSessionError::RawIntegrity(
            "redelegation membership ordering is incomplete".to_owned(),
        ));
    }
    let position = order
        .iter()
        .position(|value| *value == item)
        .ok_or_else(|| domain("redelegation member is absent"))?;
    let position = u32::try_from(position + 1).map_err(domain)?;
    authenticate(
        trace,
        iterable_position_key(prefix, &item),
        ExpectedRaw::Exact(position.to_le_bytes().to_vec()),
        "redelegation membership",
    )
}

/// Authenticates append authority against a complete semantic caller list.
/// Existing source membership remains; every new physical slot must be absent.
/// Reads share the invocation trace with the serializer's second checks.
fn authenticate_new_membership(
    order: &[[u8; 20]],
    expected: &[[u8; 20]],
    prefix: &[u8],
    item: [u8; 20],
    trace: &mut FinalChainNativeRawTrace<'_>,
) -> Result<(), FinalChainNativeSessionError> {
    let ordered = order
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    if ordered.len() != order.len()
        || ordered != expected.iter().copied().collect()
        || ordered.contains(&item)
    {
        return Err(FinalChainNativeSessionError::RawIntegrity(
            "redelegation append ordering is incomplete or already contains destination".to_owned(),
        ));
    }
    let count = u32::try_from(order.len()).map_err(domain)?;
    let position = count
        .checked_add(1)
        .ok_or_else(|| domain("redelegation append position overflow"))?;
    authenticate(
        trace,
        iterable_position_key(prefix, &item),
        ExpectedRaw::Empty,
        "new redelegation membership",
    )?;
    authenticate(
        trace,
        iterable_item_key(prefix, position),
        ExpectedRaw::Empty,
        "new redelegation item",
    )?;
    authenticate(
        trace,
        iterable_count_key(prefix),
        ExpectedRaw::Exact(count.to_le_bytes().to_vec()),
        "new redelegation count",
    )
}

fn redelegate_result(
    outcome: DposApplyOutcome,
    quote: FinalChainNativeGasQuote,
    raw_mutations: Vec<FinalChainNativeRawMutation>,
) -> FinalChainNativeInvocationResult {
    redelegate_result_with_accounts(outcome, quote, raw_mutations, Vec::new())
}

fn redelegate_result_with_accounts(
    outcome: DposApplyOutcome,
    quote: FinalChainNativeGasQuote,
    raw_mutations: Vec<FinalChainNativeRawMutation>,
    account_mutations: Vec<FinalChainNativeOrdinaryMutation>,
) -> FinalChainNativeInvocationResult {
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
    FinalChainNativeInvocationResult::Completed(FinalChainNativeOutcome {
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
    })
}
