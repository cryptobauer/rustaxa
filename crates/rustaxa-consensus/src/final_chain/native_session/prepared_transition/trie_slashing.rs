//! Slashing contract calls against current and delayed authenticated storage.

use super::*;
use raw::FinalChainNativeRawTrace;

pub(super) fn prepare(
    _owner: &FinalChain,
    request: &FinalChainNativeRequest,
    _state: &dyn FinalChainNativeStateRead,
) -> Result<(FinalChainGas, PreparedKind), FinalChainNativeSessionError> {
    let gas = slashing::required_gas(&request.input);
    let kind = if request.supplied_gas < gas {
        PreparedKind::InsufficientGas
    } else {
        PreparedKind::Slashing(request.input.clone())
    };
    Ok((gas, kind))
}

pub(super) fn invoke(
    source: &TrieCallRules<'_>,
    delayed: &frozen_eligibility::FinalizedEligibility,
    request: &FinalChainNativeRequest,
    kind: PreparedKind,
    quote: FinalChainNativeGasQuote,
    state: &dyn FinalChainNativeStateRead,
    accepted_proofs: &mut BTreeSet<ConcreteStorageKey>,
) -> Result<FinalChainNativeInvocationResult, FinalChainNativeSessionError> {
    let PreparedKind::Slashing(input) = kind else {
        return Err(FinalChainNativeSessionError::NotPrepared);
    };
    let Some(selector) = input.get(..4) else {
        return Ok(slashing::failed(
            quote,
            format!(
                "data too short ( {:b}ytes) for abi method lookup",
                input.len()
            ),
        ));
    };
    if selector == SLASHING_COMMIT_DOUBLE_VOTING_PROOF_SELECTOR {
        if input.len() == 4 {
            return Ok(slashing::failed(quote, insufficient_length(0)));
        }
        return commit_proof(
            source,
            delayed,
            request.period,
            &input,
            quote,
            state,
            accepted_proofs,
        );
    }
    let output = if selector == SLASHING_GET_JAILED_VALIDATORS_SELECTOR {
        let list = delayed
            .jailed_validators()
            .map_err(custody::map_kernel_error)?;
        encode_abi_address_array(&list)
    } else if selector == SLASHING_GET_JAIL_BLOCK_SELECTOR {
        let Some(word) = input.get(4..36) else {
            return Ok(slashing::failed(
                quote,
                insufficient_length(input.len() - 4),
            ));
        };
        let address = word[12..].try_into().expect("ABI address width");
        let end = delayed
            .jail_block(address)
            .map_err(custody::map_kernel_error)?;
        abi_word_from_u64(end.unwrap_or_default()).to_vec()
    } else {
        return Ok(slashing::failed(
            quote,
            format!(
                "no method with id: 0x{}",
                slashing::selector_hex_bytes(selector)
            ),
        ));
    };
    Ok(slashing::completed(
        quote,
        None,
        output,
        vec![],
        vec![],
        vec![],
    ))
}

fn insufficient_length(length: usize) -> String {
    format!("abi: cannot marshal in to go type: length insufficient {length} require 32")
}

fn commit_proof(
    source: &TrieCallRules<'_>,
    delayed: &frozen_eligibility::FinalizedEligibility,
    period: FinalChainBlockNumber,
    input: &[u8],
    quote: FinalChainNativeGasQuote,
    state: &dyn FinalChainNativeStateRead,
    accepted_proofs: &mut BTreeSet<ConcreteStorageKey>,
) -> Result<FinalChainNativeInvocationResult, FinalChainNativeSessionError> {
    let owner = source.owner();
    let error_outcome = |error: LegacyDoubleVotingProofDecodeError| {
        if owner.correction_stage_at(period).slashing_hard_error()
            && let LegacyDoubleVotingProofDecodeError::NestedRlp(message) = &error
        {
            return Err(FinalChainNativeSessionError::MalformedNestedSlashingProof(
                message.clone(),
            ));
        }
        Ok(slashing::failed(quote, slashing::legacy_error(&error)))
    };
    let proof_key = match crate::slashing::decoded_double_voting_proof_storage_key(input) {
        Ok(hash) => ConcreteStorageKey(hash.0),
        Err(error) => return error_outcome(error),
    };
    let mut trace = FinalChainNativeRawTrace::new(state);
    if accepted_proofs.contains(&proof_key)
        || matches!(trace.current(SLASHING_CONTRACT_ADDRESS, proof_key)?, ConcreteRead::Present(bytes) if !bytes.is_empty())
    {
        return Ok(slashing::failed(
            quote,
            "Existing double voting proof".into(),
        ));
    }
    let proof = match verify_legacy_double_voting_proof_call_data(input) {
        Ok(proof) => proof,
        Err(error) => return error_outcome(error),
    };
    let offender = proof.offender.0;
    let stake = delayed.stake(offender).map_err(custody::map_kernel_error)?;
    if stake < source.trie_eligibility_policy()?.threshold {
        return Ok(slashing::failed(
            quote,
            "Votes validators is not a validator".into(),
        ));
    }
    let jail_time = if owner.cacti_active(period) {
        owner.rewards_config.cacti_jail_time
    } else {
        owner.rewards_config.magnolia_jail_time
    };
    let start = period.as_u64();
    let end = start.wrapping_add(jail_time);
    let jail = ConcreteStorageKey(concrete_storage_key(&[&[0], &offender]));
    if let ConcreteRead::Present(bytes) = trace.current(SLASHING_CONTRACT_ADDRESS, jail)? {
        exact_rlp(&bytes, "slashing jail block")?
            .as_val::<u64>()
            .map_err(|_| raw_integrity("slashing jail block", "invalid block number"))?;
    }
    trace.put(SLASHING_CONTRACT_ADDRESS, jail, concrete_rlp_u64(end))?;
    let mut jailed = delayed
        .jailed_validators()
        .map_err(custody::map_kernel_error)?;
    if !jailed.contains(&offender) {
        jailed.push(offender);
        let mut list = [0; 32];
        list[31] = 2;
        trace.put(
            SLASHING_CONTRACT_ADDRESS,
            ConcreteStorageKey(list),
            slashing::encode_jailed(&jailed),
        )?;
    }
    let account = state.account(SLASHING_CONTRACT_ADDRESS)?;
    let ordinary = if account.nonce.is_zero() {
        vec![FinalChainNativeOrdinaryMutation::NonceReplace {
            address: SLASHING_CONTRACT_ADDRESS,
            expected_exists: account.exists,
            expected: account.nonce,
            replacement: FinalChainNonce::from_u64(1),
        }]
    } else {
        Vec::new()
    };
    trace.put(SLASHING_CONTRACT_ADDRESS, proof_key, concrete_rlp_u64(1))?;
    let log = slashing_jailed_log(offender, start, end).map_err(custody::map_kernel_error)?;
    accepted_proofs.insert(proof_key);
    Ok(slashing::completed(
        quote,
        None,
        Vec::new(),
        ordinary,
        trace.finish(),
        vec![FinalChainCallLog {
            address: log.address,
            topics: log.topics,
            data: log.data,
        }],
    ))
}
