//! Taraxa validator registration and metadata writes against the current journal.

use super::trie_custody::iterable;
use super::*;
use custody::*;
use raw::FinalChainNativeRawTrace;

type NativeResult<T> = Result<T, FinalChainNativeSessionError>;

#[derive(Default)]
pub(super) struct InputEffects {
    pub(super) mutations: Vec<FinalChainNativeInputMutation>,
    pub(super) aliases: Vec<FinalChainNativeInputAlias>,
}

pub(super) fn prepare(
    owner: &FinalChain,
    request: &FinalChainNativeRequest,
    selector: [u8; 4],
) -> NativeResult<(FinalChainGas, PreparedKind)> {
    let admission = owner
        .native_invocation_admission(
            &DposTransaction::MalformedMutation { selector },
            request.period,
            request.depth,
            request.value.value(),
            request.supplied_gas,
            None,
        )
        .map_err(map_kernel_error)?;
    use crate::final_chain::native_admission::NativeAdmissionFailure as Failure;
    let kind = match admission.failure {
        Some(Failure::InsufficientGas) => PreparedKind::InsufficientGas,
        Some(Failure::NestedBeforeFix) => PreparedKind::NestedCallRejected,
        Some(Failure::NonPayable) => PreparedKind::NonPayable,
        None => {
            let decoded = if selector == DPOS_REGISTER_VALIDATOR_SELECTOR {
                registration::decode_registration(request).map(DposTransaction::Register)
            } else {
                validator_info::decode(&request.input, request.caller)
            };
            decoded
                .map(PreparedKind::SelectedCustody)
                .unwrap_or_else(PreparedKind::AbiFailure)
        }
    };
    Ok((admission.required_gas, kind))
}

fn read(
    trace: &mut FinalChainNativeRawTrace<'_>,
    key: ConcreteStorageKey,
) -> NativeResult<Vec<u8>> {
    Ok(match trace.current(DPOS_CONTRACT_ADDRESS, key)? {
        ConcreteRead::Present(bytes) => bytes,
        _ => Vec::new(),
    })
}

fn fail(
    quote: FinalChainNativeGasQuote,
    error: DposContractError,
) -> NativeResult<FinalChainNativeInvocationResult> {
    invoke::terminal_result(PreparedKind::AbiFailure(error.legacy_message()), quote)
}

fn success(
    quote: FinalChainNativeGasQuote,
    trace: FinalChainNativeRawTrace<'_>,
    logs: Vec<ReceiptLog>,
) -> FinalChainNativeInvocationResult {
    FinalChainNativeInvocationResult::Completed(FinalChainNativeOutcome {
        status: FinalChainNativeStatus::Success,
        gas_used: quote.required_gas,
        output: Vec::new(),
        account_mutations: Vec::new(),
        raw_mutations: trace.finish(),
        logs: logs
            .into_iter()
            .map(|log| FinalChainCallLog {
                address: log.address,
                topics: log.topics,
                data: log.data,
            })
            .collect(),
    })
}

pub(super) fn require_member(
    state: &dyn FinalChainNativeStateRead,
    validator: [u8; 20],
) -> NativeResult<()> {
    let mut trace = FinalChainNativeRawTrace::new(state);
    if !iterable::exists(&mut trace, &[0, 5], &validator)? {
        return Err(raw_integrity(
            "validator modification",
            "nonexistent validator",
        ));
    }
    Ok(())
}

pub(super) fn info(
    transaction: DposTransaction,
    quote: FinalChainNativeGasQuote,
    state: &dyn FinalChainNativeStateRead,
) -> NativeResult<FinalChainNativeInvocationResult> {
    let DposTransaction::SetValidatorInfo {
        owner,
        validator,
        description,
        endpoint,
    } = transaction
    else {
        return Err(FinalChainNativeSessionError::UnsupportedOperation);
    };
    if endpoint.len() > DPOS_MAX_ENDPOINT_LENGTH {
        return fail(quote, DposContractError::MaxEndpointLengthExceeded);
    }
    if description.len() > DPOS_MAX_DESCRIPTION_LENGTH {
        return fail(quote, DposContractError::MaxDescriptionLengthExceeded);
    }
    let mut trace = FinalChainNativeRawTrace::new(state);
    let stored = read(&mut trace, validator_owner_key(validator))?;
    if owner != owner_address(&stored) {
        return fail(quote, DposContractError::WrongOwnerAcc);
    }
    let key = validator_info_key(validator);
    let bytes = read(&mut trace, key)?;
    if bytes.is_empty() {
        return fail(quote, DposContractError::NonExistentValidator);
    }
    let row = super::super::exact_rlp(&bytes, "validator info")?;
    if row
        .item_count()
        .map_err(|e| raw_integrity("validator info", e))?
        != 2
    {
        return Err(raw_integrity("validator info", "expected two strings"));
    }
    for index in [0, 1] {
        row.at(index)
            .and_then(|x| x.data())
            .map_err(|e| raw_integrity("validator info", e))?;
    }
    require_member(state, validator)?;
    let mut updated = rlp::RlpStream::new_list(2);
    updated.append(&description).append(&endpoint);
    trace.put(DPOS_CONTRACT_ADDRESS, key, updated.out().to_vec())?;
    Ok(success(
        quote,
        trace,
        vec![dpos_validator_info_set_log(validator)],
    ))
}

/// Go's BytesToAddress keeps the low twenty bytes and pads on the left.
pub(in crate::final_chain::native_session) fn owner_address(bytes: &[u8]) -> [u8; 20] {
    let n = bytes.len().min(20);
    let mut owner = [0; 20];
    owner[20 - n..].copy_from_slice(&bytes[bytes.len() - n..]);
    owner
}

pub(super) fn register(
    source: &TrieCallRules<'_>,
    request: &FinalChainNativeRequest,
    mut registration: DposRegistration,
    quote: FinalChainNativeGasQuote,
    state: &dyn FinalChainNativeStateRead,
    input: &mut InputEffects,
    delta: &mut TrieStakeDelta,
) -> NativeResult<FinalChainNativeInvocationResult> {
    let vrf_offset = registration::prepare_input(request, &mut registration, &mut input.mutations)?;
    let validator = registration.validator;
    let owner = request.caller;
    match validate_dpos_registration_proof(&registration.proof, validator)
        .map_err(map_kernel_error)?
    {
        DposRegistrationProofValidation::Valid => {}
        DposRegistrationProofValidation::WrongProof => {
            return fail(quote, DposContractError::WrongProof);
        }
        DposRegistrationProofValidation::RecoveryError(error) => {
            return fail(quote, DposContractError::LegacyMessage(error));
        }
    }
    let cfg = source.trie_config()?;
    let amount = request.value.value();
    let metadata = &registration.metadata;
    if *amount < BigUint::from_bytes_be(&cfg.minimum_deposit.to_big_endian()) {
        return fail(quote, DposContractError::InsufficientDelegation);
    }
    if metadata.endpoint.len() > DPOS_MAX_ENDPOINT_LENGTH {
        return fail(quote, DposContractError::MaxEndpointLengthExceeded);
    }
    if metadata.description.len() > DPOS_MAX_DESCRIPTION_LENGTH {
        return fail(quote, DposContractError::MaxDescriptionLengthExceeded);
    }
    if registration.vrf_key.len() != 32 {
        return fail(quote, DposContractError::WrongVrfKey);
    }
    if metadata.commission > DPOS_MAX_COMMISSION {
        return fail(quote, DposContractError::CommissionOverflow);
    }
    let mut trace = FinalChainNativeRawTrace::new(state);
    if iterable::exists(&mut trace, &[0, 5], &validator)? {
        return fail(quote, DposContractError::ExistentValidator);
    }
    let delegation = delegation_key(validator, owner);
    if !read(&mut trace, delegation)?.is_empty() {
        return fail(
            quote,
            DposContractError::LegacyMessage("Delegation already exist".into()),
        );
    }
    let block = request.period.as_u64();
    let node = reward_node_key(validator, block);
    if !read(&mut trace, node)?.is_empty() {
        return fail(
            quote,
            DposContractError::LegacyMessage("Fatal error state is broken".into()),
        );
    }
    if *amount > BigUint::from_bytes_be(&cfg.validator_maximum_stake.to_big_endian()) {
        return fail(quote, DposContractError::ValidatorsMaxStakeExceeded);
    }
    let stake = U256::from_big_endian(&amount.to_bytes_be());
    let validator_row = |stake| {
        semantic_port::encode_validator_facts(
            (stake, metadata.commission, block, block, 0),
            source.owner().magnolia_active(request.period),
        )
    };
    let contract = DPOS_CONTRACT_ADDRESS;
    trace.put(
        contract,
        validator_key(validator),
        validator_row(U256::zero()),
    )?;
    trace.put(
        contract,
        validator_info_key(validator),
        encode_validator_info(metadata),
    )?;
    let mut pools = rlp::RlpStream::new_list(2);
    pools.append(&0_u8).append(&0_u8);
    trace.put(contract, rewards_key(validator), pools.out().to_vec())?;
    trace.put(contract, validator_owner_key(validator), owner.to_vec())?;
    let vrf = validator_vrf_key(validator);
    input.aliases.push(FinalChainNativeInputAlias {
        scope: FinalChainNativeInputAliasScope::SharedJournal,
        address: contract,
        key: vrf,
        offset: vrf_offset,
        length: registration.vrf_key.len(),
    });
    trace.put(contract, vrf, registration.vrf_key)?;
    iterable::add(&mut trace, &[0, 5], &validator)?;
    let mut logs = vec![dpos_validator_registered_log(validator)];
    if !stake.is_zero() {
        logs.push(dpos_delegated_log(owner, validator, stake).map_err(map_kernel_error)?);
        let mut row = rlp::RlpStream::new_list(2);
        row.append(&stake).append(&block);
        trace.put(contract, delegation, row.out().to_vec())?;
        iterable::add(&mut trace, &delegator_validators_prefix(owner), &validator)?;
        trace.put(contract, validator_key(validator), validator_row(stake))?;
        delta.delegated += num_bigint::BigInt::from(amount.clone());
        delta.votes += cfg.votes(
            stake,
            request.period >= source.owner().rewards_config.aspen_part_one_period,
        )?;
    }
    let mut reward_state = rlp::RlpStream::new_list(2);
    reward_state
        .append(&0_u8)
        .append(&(if stake.is_zero() { 1_u32 } else { 2 }));
    trace.put(contract, node, reward_state.out().to_vec())?;
    Ok(success(quote, trace, logs))
}
