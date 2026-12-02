//! Records exact state reads for native invocation and rewards replay.

use super::*;

#[derive(Clone, Debug, Default)]
pub(super) struct RecordedReads {
    accounts: BTreeMap<[u8; 20], FinalChainNativeAccount>,
    raw: BTreeMap<RawIdentity, ConcreteRead<Vec<u8>>>,
}

impl RecordedReads {
    pub(super) fn invocation_context(
        self,
        request: FinalChainNativeRequest,
        ordinary_mutations: &[FinalChainNativeOrdinaryMutation],
        raw_mutations: &[FinalChainNativeRawMutation],
    ) -> FinalChainNativeInvocationContext {
        FinalChainNativeInvocationContext {
            request,
            accounts: self.accounts.into_iter().collect(),
            raw_reads: self
                .raw
                .into_iter()
                .map(|((address, key), value)| FinalChainNativeRawRead {
                    address,
                    key,
                    value,
                })
                .collect(),
            ordinary_mutations: ordinary_mutations.to_vec(),
            raw_mutations: raw_mutations.to_vec(),
        }
    }

    pub(super) fn rewards_context(
        self,
        outcome: &FinalChainNativeRewardsOutcome,
    ) -> FinalChainNativeRewardsContext {
        FinalChainNativeRewardsContext {
            boundaries: outcome.boundaries.clone(),
            accounts: self.accounts.into_iter().collect(),
            raw_reads: self
                .raw
                .into_iter()
                .map(|((address, key), value)| FinalChainNativeRawRead {
                    address,
                    key,
                    value,
                })
                .collect(),
            ordinary_mutations: outcome.account_mutations.clone(),
            raw_mutations: outcome.raw_mutations.clone(),
        }
    }
}

/// Read-through recorder for one prepare/invoke pair or terminal rewards phase.
///
/// Every request reaches the current journal. Repeated reads are accepted only
/// when the exact account facts or raw classification and bytes are unchanged.
/// The resulting context therefore contains unique, actually consumed reads.
pub(super) struct RecordingRead<'a> {
    journal: &'a dyn NativeJournalRead,
    reads: RefCell<RecordedReads>,
}

impl<'a> RecordingRead<'a> {
    pub(super) fn new(journal: &'a dyn NativeJournalRead, reads: RecordedReads) -> Self {
        Self {
            journal,
            reads: RefCell::new(reads),
        }
    }

    pub(super) fn into_reads(self) -> RecordedReads {
        self.reads.into_inner()
    }
}

impl FinalChainNativeStateRead for RecordingRead<'_> {
    fn borrowed_raw_storage(&self, address: [u8; 20], key: &ConcreteStorageKey) -> Option<Vec<u8>> {
        self.journal.borrowed_raw_storage(address, key)
    }

    fn observe_stage(
        &self,
        event: rustaxa_consensus::native_session::FinalChainNativeStageEvent<'_>,
    ) {
        if !rustaxa_evm::journal::duration_journal_is_armed() {
            return;
        }
        use rustaxa_consensus::native_session::FinalChainNativeStageEvent as E;
        fn bytes(out: &mut Vec<u8>, value: &[u8]) {
            out.extend_from_slice(&(value.len() as u64).to_be_bytes());
            out.extend_from_slice(value);
        }
        fn signed(out: &mut Vec<u8>, value: &num_bigint::BigInt) {
            let (sign, magnitude) = value.to_bytes_be();
            out.push(match sign {
                num_bigint::Sign::Minus => 0,
                num_bigint::Sign::NoSign => 1,
                num_bigint::Sign::Plus => 2,
            });
            bytes(
                out,
                if sign == num_bigint::Sign::NoSign {
                    &[]
                } else {
                    &magnitude
                },
            );
        }
        fn raw(out: &mut Vec<u8>, value: &ConcreteRead<Vec<u8>>) {
            match value {
                ConcreteRead::Absent => out.push(0),
                ConcreteRead::Tombstone => out.push(1),
                ConcreteRead::Present(v) => {
                    out.push(2);
                    bytes(out, v);
                }
            }
        }
        let mut value = Vec::new();
        let (kind, address, key) = match event {
            E::SlashingCurrentGet {
                begin,
                purpose,
                key,
                expected,
            } => {
                value.push(u8::from(begin));
                value.push(purpose);
                value.extend_from_slice(&(expected.len() as u64).to_be_bytes());
                value.extend_from_slice(expected);
                (
                    "slashing_current_get",
                    [
                        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xee,
                    ],
                    key.0.to_vec(),
                )
            }
            E::SlashingDelayedList {
                origin,
                selected_period,
                retained_identity,
                validators,
                proof_status,
                proof_validators,
            } => {
                value.push(2);
                value.push(origin);
                if let Some(period) = selected_period {
                    value.push(1);
                    value.extend_from_slice(&period.to_be_bytes());
                } else {
                    value.push(0);
                }
                if let Some(identity) = retained_identity {
                    value.push(1);
                    value.extend_from_slice(&identity.period.as_u64().to_be_bytes());
                    value.extend_from_slice(&identity.state_root);
                } else {
                    value.push(0);
                }
                value.extend_from_slice(&(validators.len() as u64).to_be_bytes());
                for address in validators {
                    value.extend_from_slice(address);
                }
                value.push(proof_status);
                value.extend_from_slice(&(proof_validators.len() as u64).to_be_bytes());
                for address in proof_validators {
                    value.extend_from_slice(address);
                }
                (
                    "slashing_delayed_list",
                    [
                        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xee,
                    ],
                    Vec::new(),
                )
            }
            E::RewardMap {
                begin,
                map_scope,
                address,
                ordinal,
            } => {
                value.push(u8::from(begin));
                value.push(u8::from(map_scope));
                value.extend_from_slice(&ordinal.to_be_bytes());
                ("reward_map", address, Vec::new())
            }
            E::RewardValidatorExists { address, exists } => {
                value.push(u8::from(exists));
                ("reward_validator_exists", address, Vec::new())
            }
            E::RewardFeeSource {
                address,
                value: fee,
            } => {
                value.extend_from_slice(&fee);
                ("reward_fee_source", address, Vec::new())
            }
            E::RewardDisabled { period, sources } => {
                value.extend_from_slice(&period.to_be_bytes());
                value.extend_from_slice(&(sources.len() as u64).to_be_bytes());
                for source in sources {
                    value.extend_from_slice(&source.to_be_bytes());
                }
                ("reward_disabled", [0; 20], Vec::new())
            }
            E::RewardPhase {
                kind,
                period,
                ordinal,
                begin,
            } => {
                value.push(kind);
                value.push(u8::from(begin));
                value.extend_from_slice(&period.to_be_bytes());
                value.extend_from_slice(&ordinal.to_be_bytes());
                ("reward_phase", [0; 20], Vec::new())
            }
            E::Phase { prepare, begin } => {
                let kind = match (prepare, begin) {
                    (true, true) => "prepare_begin",
                    (true, false) => "prepare_end",
                    (false, true) => "invoke_begin",
                    (false, false) => "invoke_end",
                };
                (kind, [0; 20], Vec::new())
            }
            E::AccountRead { address, account } => {
                value.push(u8::from(account.exists));
                bytes(&mut value, &account.nonce.to_bytes());
                signed(&mut value, &account.balance);
                ("stage_account_read", address, Vec::new())
            }
            E::AccountProbe {
                address,
                account,
                purpose,
            } => {
                value.push(u8::from(account.exists));
                bytes(&mut value, &account.nonce.to_bytes());
                signed(&mut value, &account.balance);
                ("stage_account_probe", address, vec![purpose])
            }
            E::AccountWrite(mutation) => {
                let address = match mutation {
                    FinalChainNativeOrdinaryMutation::NonceReplace {
                        address,
                        expected_exists,
                        expected,
                        replacement,
                    } => {
                        value.extend([0, u8::from(*expected_exists)]);
                        bytes(&mut value, &expected.to_bytes());
                        bytes(&mut value, &replacement.to_bytes());
                        *address
                    }
                    FinalChainNativeOrdinaryMutation::EnsureExists {
                        address,
                        expected_exists,
                    } => {
                        value.extend([1, u8::from(*expected_exists)]);
                        *address
                    }
                    FinalChainNativeOrdinaryMutation::Touch {
                        address,
                        expected_exists,
                    } => {
                        value.extend([2, u8::from(*expected_exists)]);
                        *address
                    }
                    FinalChainNativeOrdinaryMutation::BalanceReplace {
                        address,
                        expected_exists,
                        expected,
                        replacement,
                    } => {
                        value.extend([3, u8::from(*expected_exists)]);
                        signed(&mut value, expected);
                        signed(&mut value, replacement);
                        *address
                    }
                };
                ("stage_account_write", address, Vec::new())
            }
            E::RawRead {
                address,
                key,
                value: read,
                semantic,
            } => {
                raw(&mut value, read);
                (
                    if semantic {
                        "stage_raw_read"
                    } else {
                        "stage_raw_probe"
                    },
                    address,
                    key.0.to_vec(),
                )
            }
            E::RawWrite(mutation) => {
                raw(&mut value, &mutation.expected);
                match &mutation.operation {
                    FinalChainNativeRawOperation::Delete => value.push(0),
                    FinalChainNativeRawOperation::Put(v) => {
                        value.push(1);
                        bytes(&mut value, v.as_bytes());
                    }
                }
                ("stage_raw_write", mutation.address, mutation.key.0.to_vec())
            }
        };
        rustaxa_evm::journal::duration_journal_stage_event(kind, address, &key, &value);
    }

    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<FinalChainNativeAccount, FinalChainNativeStateReadError> {
        let account = self.journal.account(address).map_err(state_read_error)?;
        let account = FinalChainNativeAccount {
            exists: account.exists,
            nonce: account.nonce,
            balance: account.balance.value().clone(),
        };
        let mut reads = self.reads.borrow_mut();
        if let Some(previous) = reads.accounts.get(&address) {
            if previous != &account {
                return Err(FinalChainNativeStateReadError::Invariant(format!(
                    "native account read changed during one phase: {address:?}"
                )));
            }
        } else {
            reads.accounts.insert(address, account.clone());
        }
        Ok(account)
    }

    fn raw_storage(
        &self,
        address: [u8; 20],
        key: &ConcreteStorageKey,
    ) -> Result<ConcreteRead<Vec<u8>>, FinalChainNativeStateReadError> {
        let value = self
            .journal
            .raw_storage(address, key)
            .map_err(state_read_error)?;
        let identity = (address, *key);
        let mut reads = self.reads.borrow_mut();
        if let Some(previous) = reads.raw.get(&identity) {
            if previous != &value {
                return Err(FinalChainNativeStateReadError::Invariant(format!(
                    "native raw read changed during one phase: {address:?}/{key:?}"
                )));
            }
        } else {
            reads.raw.insert(identity, value.clone());
        }
        Ok(value)
    }
}
