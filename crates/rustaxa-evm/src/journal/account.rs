//! Account metadata, balance, nonce and code reads and updates.

use super::duration::{
    duration_journal_account_event, duration_journal_event, duration_journal_is_armed,
    duration_journal_signed,
};
use super::lifecycle::JournalLifecycleEvent;
use super::settlement::JournalAccountMetadata;
use super::{ExecutionJournal, JournalAccount, JournalAddress, JournalError, Undo};
use crate::contracts::{ExecutionBalance, NativeJournalAccount};
use num_bigint::{BigInt, BigUint};
use rustaxa_types::FinalChainNonce;
use rustaxa_types::concrete_state::execution::ConcreteExecutionRead;
use rustaxa_types::concrete_state::{ConcreteRead, ConcreteReadError};
use std::{borrow::Cow, collections::btree_map::Entry};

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
        self.current_account_metadata(address)
            .map_err(JournalError::from)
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
        if let Some(code) = account.code.as_ref() {
            let result =
                validate_code(address, account.code_hash, account.code_size, code.clone())?;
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
        let source_exists = source.exists;
        let source_balance = source.balance.clone();
        let destination = self.load_account(beneficiary)?;
        if !source_exists || source_balance.value() == &BigInt::default() {
            self.touch_account(beneficiary)?;
        } else {
            let balance =
                ExecutionBalance::new(destination.balance.value() + source_balance.value());
            self.set_balance(beneficiary, balance)?;
        }
        // A self-beneficiary touch can create the source after the existence check.
        if !source_exists {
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

    fn load_account(&mut self, address: JournalAddress) -> Result<&JournalAccount, JournalError> {
        let account = match self.accounts.entry(address) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(read_account(self.reader.account(address)?)),
        };
        duration_journal_account_event("read_account", address, account);
        Ok(account)
    }

    pub(super) fn ensure_account(&mut self, address: JournalAddress) -> Result<(), JournalError> {
        if self.load_account(address)?.exists {
            return Ok(());
        }
        let lifecycle_creation = self.lifecycle_events.len();
        self.lifecycle_events
            .push(JournalLifecycleEvent::AccountCreated {
                address,
                frame: self.checkpoints.last().map(|frame| frame.lifecycle_frame),
                saved_absent: true,
            });
        duration_journal_event("create", address, &[], &[]);
        let previous = self.accounts.insert(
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
        self.undo.push(Undo::Creation {
            address,
            previous,
            lifecycle_creation,
        });
        Ok(())
    }

    pub(super) fn current_account(
        &self,
        address: JournalAddress,
    ) -> Result<NativeJournalAccount, ConcreteReadError> {
        let account = self.current_account_metadata(address)?;
        Ok(NativeJournalAccount {
            exists: account.exists,
            nonce: account.nonce,
            balance: account.balance,
        })
    }

    fn current_account_metadata(
        &self,
        address: JournalAddress,
    ) -> Result<JournalAccountMetadata, ConcreteReadError> {
        let account = self.current_account_state(address)?;
        let exists = account.exists;
        let code_size = account.code_size;
        let code_hash = account.code_hash;
        let (nonce, balance) = match account {
            Cow::Owned(account) => (account.nonce, account.balance),
            Cow::Borrowed(account) => (account.nonce.clone(), account.balance.clone()),
        };
        Ok(JournalAccountMetadata {
            exists,
            code_size,
            code_hash,
            nonce,
            balance,
        })
    }

    pub(super) fn current_account_state(
        &self,
        address: JournalAddress,
    ) -> Result<Cow<'_, JournalAccount>, ConcreteReadError> {
        let account = match self.accounts.get(&address) {
            Some(account) => Cow::Borrowed(account),
            None => Cow::Owned(read_account(self.reader.account(address)?)),
        };
        duration_journal_account_event("read_account", address, &account);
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
