//! Account metadata, balance, nonce and code reads and updates.

#[cfg(feature = "synthetic-fixtures")]
use super::cleanup_diagnostic_observer;
use super::duration::{
    duration_journal_account_facts, duration_journal_event, duration_journal_is_armed,
    duration_journal_signed,
};
use super::lifecycle::JournalLifecycleEvent;
use super::settlement::JournalAccountMetadata;
use super::{ExecutionJournal, JournalAccount, JournalAddress, JournalError, Undo};
use crate::contracts::{ExecutionBalance, NativeJournalAccount};
use num_bigint::{BigInt, BigUint};
use rustaxa_types::FinalChainNonce;
#[cfg(feature = "synthetic-fixtures")]
use rustaxa_types::concrete_state::ConcreteStorageKey;
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteReadError};

impl<R: ConcreteExecutionRead> ExecutionJournal<R> {
    /// Reads current account existence, nonce and signed balance.
    pub fn account(&self, address: JournalAddress) -> Result<NativeJournalAccount, JournalError> {
        self.current_account(address).map_err(JournalError::from)
    }

    /// Reads current account metadata without narrowing nonce or balance.
    pub fn account_metadata(
        &self,
        address: JournalAddress,
    ) -> Result<JournalAccountMetadata, JournalError> {
        let account = self.current_account_state(address)?;
        Ok(JournalAccountMetadata {
            exists: account.exists,
            nonce: account.nonce,
            balance: account.balance,
            code_hash: account.code_hash,
            code_size: account.code_size,
        })
    }

    /// Reads the transaction-local destroyed flag without changing account state.
    pub(crate) fn previously_destroyed(
        &self,
        address: JournalAddress,
    ) -> Result<bool, JournalError> {
        Ok(self.current_account_state(address)?.suicided)
    }

    /// Loads and validates current code for one account.
    ///
    /// Absent accounts and existing zero-code accounts both return empty bytes;
    /// callers retain their distinct existence/hash facts from
    /// [`Self::account_metadata`]. Missing, corrupt, wrong-size or wrong-hash
    /// referenced code aborts execution as infrastructure failure.
    pub fn account_code(&self, address: JournalAddress) -> Result<Vec<u8>, JournalError> {
        let account = self.current_account_state(address)?;
        if !account.exists || account.code_size == 0 {
            duration_journal_event("read_code", address, &[], &[]);
            return Ok(Vec::new());
        }
        if let Some(code) = account.code {
            let result = validate_code(address, account.code_hash, account.code_size, code)?;
            duration_journal_event("read_code", address, &[], &result);
            return Ok(result);
        }
        let code_hash = account
            .code_hash
            .ok_or(JournalError::MissingCodeHash { address })?;
        let code = match self.reader.code(code_hash)? {
            ConcreteRead::Present(code) => code,
            ConcreteRead::Absent | ConcreteRead::Tombstone => {
                return Err(JournalError::ReferencedCodeMissing { address, code_hash });
            }
        };
        let result = validate_code(address, Some(code_hash), account.code_size, code)?;
        duration_journal_event("read_code", address, &[], &result);
        Ok(result)
    }

    /// Creates/touches an account through the ordinary rollback lane.
    pub fn touch_account(&mut self, address: JournalAddress) -> Result<(), JournalError> {
        self.ensure_account(address)?;
        let current = self.accounts.get(&address).expect("account was ensured");
        if !current.empty() {
            return Ok(());
        }
        duration_journal_event("touch", address, &[], &[]);
        self.undo.push(Undo::Touch { address });
        let account = self
            .accounts
            .get_mut(&address)
            .expect("account was ensured");
        account.times_touched = account.times_touched.saturating_add(1);
        account.mod_count = account.mod_count.saturating_add(1);
        if address == ripemd_address() {
            account.mod_count = account.mod_count.saturating_add(1);
        }
        Ok(())
    }

    /// Replaces a nonce through the ordinary rollback lane.
    pub fn set_nonce(
        &mut self,
        address: JournalAddress,
        nonce: FinalChainNonce,
    ) -> Result<(), JournalError> {
        let helper_argument = duration_journal_is_armed().then(|| {
            duration_journal_signed(&BigInt::from_bytes_be(
                num_bigint::Sign::Plus,
                &nonce.to_bytes(),
            ))
        });
        if let Some(argument) = &helper_argument {
            duration_journal_event("helper_begin", address, &[3], argument);
            duration_journal_event("helper_operation", address, &[3], argument);
        }
        let result = (|| -> Result<(), JournalError> {
            self.ensure_account(address)?;
            if self
                .accounts
                .get(&address)
                .expect("account was ensured")
                .nonce
                > nonce
            {
                return Err(JournalError::NonceDecrease);
            }
            let previous = self
                .accounts
                .get(&address)
                .expect("account was ensured")
                .nonce
                .clone();
            duration_journal_event("nonce", address, &[], &nonce.to_bytes());
            self.undo.push(Undo::Nonce { address, previous });
            let account = self
                .accounts
                .get_mut(&address)
                .expect("account was touched");
            account.nonce = nonce;
            account.mod_count = account.mod_count.saturating_add(1);
            Ok(())
        })();
        if let Some(argument) = &helper_argument {
            let mut terminal = argument.clone();
            terminal.push(u8::from(result.is_ok()));
            duration_journal_event("helper_end", address, &[3], &terminal);
        }
        result
    }

    /// Replaces a signed balance through the ordinary rollback lane.
    pub fn set_balance(
        &mut self,
        address: JournalAddress,
        balance: ExecutionBalance,
    ) -> Result<(), JournalError> {
        self.ensure_account(address)?;
        let previous = self
            .accounts
            .get(&address)
            .expect("account was ensured")
            .balance
            .clone();
        duration_journal_event(
            "balance",
            address,
            &[],
            &duration_journal_signed(balance.value()),
        );
        self.undo.push(Undo::Balance { address, previous });
        let account = self
            .accounts
            .get_mut(&address)
            .expect("account was touched");
        account.balance = balance;
        account.mod_count = account.mod_count.saturating_add(1);
        Ok(())
    }

    /// Subtracts a non-negative amount with the reference's zero-amount semantics.
    ///
    /// Zero ensures a missing account exists but does not dirty an existing
    /// account. A nonzero amount may produce a signed intermediate balance.
    pub fn subtract_balance(
        &mut self,
        address: JournalAddress,
        amount: &BigUint,
    ) -> Result<(), JournalError> {
        let helper_argument = duration_journal_is_armed()
            .then(|| duration_journal_signed(&BigInt::from(amount.clone())));
        if let Some(argument) = &helper_argument {
            duration_journal_event("helper_begin", address, &[2], argument);
            duration_journal_event("helper_operation", address, &[2], argument);
        }
        let result = (|| -> Result<(), JournalError> {
            self.ensure_account(address)?;
            if amount == &BigUint::default() {
                return Ok(());
            }
            let current = self.account(address)?.balance;
            self.set_balance(
                address,
                ExecutionBalance::new(current.value().clone() - BigInt::from(amount.clone())),
            )
        })();
        if let Some(argument) = &helper_argument {
            let mut terminal = argument.clone();
            terminal.push(u8::from(result.is_ok()));
            duration_journal_event("helper_end", address, &[2], &terminal);
        }
        result
    }

    /// Adds a non-negative amount with the reference's zero-amount touch behavior.
    pub fn add_balance(
        &mut self,
        address: JournalAddress,
        amount: &BigUint,
    ) -> Result<(), JournalError> {
        let helper_argument = duration_journal_is_armed()
            .then(|| duration_journal_signed(&BigInt::from(amount.clone())));
        if let Some(argument) = &helper_argument {
            duration_journal_event("helper_begin", address, &[1], argument);
            duration_journal_event("helper_operation", address, &[1], argument);
        }
        let result = (|| -> Result<(), JournalError> {
            if amount == &BigUint::default() {
                return self.touch_account(address);
            }
            self.ensure_account(address)?;
            let current = self.account(address)?.balance;
            self.set_balance(
                address,
                ExecutionBalance::new(current.value().clone() + BigInt::from(amount.clone())),
            )
        })();
        if let Some(argument) = &helper_argument {
            let mut terminal = argument.clone();
            terminal.push(u8::from(result.is_ok()));
            duration_journal_event("helper_end", address, &[1], &terminal);
        }
        result
    }

    /// Applies the historical account suicide after opcode gas admission.
    ///
    /// Transfers the full signed balance before zeroing the source and marks it
    /// for deletion at transaction settlement. Code, nonce and storage remain
    /// visible until settlement. All changes use ordinary frame rollback; raw
    /// and transient lanes retain their existing independent lifetimes. A missing
    /// source only touches the beneficiary. Self-beneficiary transfer still ends
    /// at zero. Read errors propagate before any mutation.
    pub fn selfdestruct(
        &mut self,
        address: JournalAddress,
        beneficiary: JournalAddress,
    ) -> Result<(), JournalError> {
        let source = self.load_account(address)?;
        let destination = self.load_account(beneficiary)?;
        if !source.exists || source.balance.value() == &BigInt::default() {
            self.touch_account(beneficiary)?;
        } else {
            self.set_balance(
                beneficiary,
                ExecutionBalance::new(destination.balance.value() + source.balance.value()),
            )?;
        }
        // Test existence after the beneficiary operation: a missing source that
        // is also its own beneficiary was created by the touch above. Go tests
        // IsNIL before that operation, so retain the original source fact.
        if !source.exists {
            return Ok(());
        }
        let account = self.accounts.get_mut(&address).expect("source was loaded");
        duration_journal_event("suicide", address, &beneficiary, &[]);
        self.undo.push(Undo::Suicide {
            address,
            previous: account.suicided,
            balance: account.balance.clone(),
        });
        account.suicided = true;
        account.balance = ExecutionBalance::default();
        account.mod_count = account.mod_count.saturating_add(1);
        Ok(())
    }

    /// Installs runtime code through the ordinary rollback lane.
    ///
    /// Computes the Keccak-256 identity from nonempty code, matching the reference.
    /// Empty input only ensures account existence and leaves existing code intact.
    /// Code bytes are emitted as an immutable sink row only on settlement.
    pub fn set_code(&mut self, address: JournalAddress, code: Vec<u8>) -> Result<(), JournalError> {
        self.ensure_account(address)?;
        if code.is_empty() {
            return Ok(());
        }
        duration_journal_event("code", address, &[], &code);
        self.undo.push(Undo::Code { address });
        let account = self
            .accounts
            .get_mut(&address)
            .expect("account was touched");
        account.code_hash = Some(revm::primitives::keccak256(&code).0);
        account.code_size = code.len() as u64;
        account.code = Some(code);
        account.mod_count = account.mod_count.saturating_add(1);
        Ok(())
    }

    pub(super) fn load_account(
        &mut self,
        address: JournalAddress,
    ) -> Result<JournalAccount, JournalError> {
        if let Some(account) = self.accounts.get(&address) {
            duration_journal_event(
                "read_account",
                address,
                &[],
                &duration_journal_account_facts(account),
            );
            return Ok(account.clone());
        }
        let account = read_account(self.reader.account(address)?);
        duration_journal_event(
            "read_account",
            address,
            &[],
            &duration_journal_account_facts(&account),
        );
        self.accounts.insert(address, account.clone());
        Ok(account)
    }

    pub(super) fn ensure_account(&mut self, address: JournalAddress) -> Result<(), JournalError> {
        let current = self.load_account(address)?;
        if current.exists {
            return Ok(());
        }
        let previous = self.accounts.get(&address).cloned();
        #[cfg(feature = "synthetic-fixtures")]
        {
            let mut raw_key = [0_u8; 32];
            raw_key[31] = 2;
            let raw_key = ConcreteStorageKey(raw_key);
            if cleanup_diagnostic_observer::target(address, raw_key) {
                cleanup_diagnostic_observer::origin(
                    "origin_creation",
                    &(
                        self.checkpoints.last().map(|c| c.id),
                        self.checkpoints.len(),
                        self.undo.len(),
                        previous.as_ref().map(|a| a.exists),
                        self.raw.get(&(address, raw_key)),
                    ),
                );
            }
        }
        let lifecycle_creation = self.lifecycle_events.len();
        self.lifecycle_events
            .push(JournalLifecycleEvent::AccountCreated {
                address,
                frame: self.checkpoints.last().map(|frame| frame.lifecycle_frame),
                saved_absent: !current.exists,
            });
        duration_journal_event("create", address, &[], &[]);
        self.undo.push(Undo::Creation {
            address,
            previous,
            lifecycle_creation,
        });
        self.accounts.insert(
            address,
            JournalAccount {
                exists: true,
                suicided: false,
                mod_count: 1,
                times_touched: 0,
                nonce: FinalChainNonce::zero(),
                balance: ExecutionBalance::default(),
                storage_root: None,
                code_hash: None,
                code_size: 0,
                code: None,
            },
        );
        Ok(())
    }

    pub(super) fn current_account(
        &self,
        address: JournalAddress,
    ) -> Result<NativeJournalAccount, ConcreteReadError> {
        let account = self.current_account_state(address)?;
        Ok(NativeJournalAccount {
            exists: account.exists,
            nonce: account.nonce,
            balance: account.balance,
        })
    }

    pub(super) fn current_account_state(
        &self,
        address: JournalAddress,
    ) -> Result<JournalAccount, ConcreteReadError> {
        let account = match self.accounts.get(&address) {
            Some(account) => account.clone(),
            None => read_account(self.reader.account(address)?),
        };
        duration_journal_event(
            "read_account",
            address,
            &[],
            &duration_journal_account_facts(&account),
        );
        Ok(account)
    }
}

fn read_account(
    read: ConcreteRead<rustaxa_types::concrete_state::ConcreteAccountRecord>,
) -> JournalAccount {
    match read {
        ConcreteRead::Present(record) => JournalAccount {
            exists: true,
            suicided: false,
            mod_count: 0,
            times_touched: 0,
            nonce: record.account.nonce,
            balance: ExecutionBalance::from_persisted(&record.account.balance),
            storage_root: record.account.storage_root,
            code_hash: record.account.code_hash,
            code_size: record.account.code_size,
            code: None,
        },
        ConcreteRead::Absent | ConcreteRead::Tombstone => JournalAccount {
            exists: false,
            suicided: false,
            mod_count: 0,
            times_touched: 0,
            nonce: FinalChainNonce::zero(),
            balance: ExecutionBalance::default(),
            storage_root: None,
            code_hash: None,
            code_size: 0,
            code: None,
        },
    }
}

fn ripemd_address() -> JournalAddress {
    let mut address = [0_u8; 20];
    address[19] = 3;
    address
}

fn validate_code(
    address: JournalAddress,
    code_hash: Option<[u8; 32]>,
    declared_size: u64,
    code: Vec<u8>,
) -> Result<Vec<u8>, JournalError> {
    if code.len() as u64 != declared_size {
        return Err(JournalError::CodeSizeMismatch {
            address,
            declared: declared_size,
            actual: code.len(),
        });
    }
    let declared = code_hash.ok_or(JournalError::MissingCodeHash { address })?;
    let actual: [u8; 32] = revm::primitives::keccak256(&code).into();
    if actual != declared {
        return Err(JournalError::CodeHashMismatch {
            address,
            declared,
            actual,
        });
    }
    Ok(code)
}
