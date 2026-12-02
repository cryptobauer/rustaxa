//! Verifies transaction policy and plans insertion from known, queue, and account facts.

use super::*;

/// C++-originated facts required by TransactionManager::verifyTransaction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionManagerVerifyTransactionFact {
    /// Transaction hash for input integrity checks.
    pub tx_hash: H256,
    /// Transaction chain id from the envelope header.
    pub chain_id: u64,
    /// Expected chain id configured by the current node.
    pub expected_chain_id: u64,
    /// Gas limit declared by the transaction.
    pub gas_limit: u64,
    /// Maximum allowed gas limit from genesis configuration.
    pub max_gas_limit: u64,
    /// Last finalized block number, used by C++ to resolve hardfork status.
    pub last_block_number: u64,
    /// Whether Cornus hardfork rules are active for this decision.
    pub cornus_active: bool,
    /// Whether intrinsic gas check was already computed in C++.
    pub intrinsic_gas_covered: bool,
    /// Whether signature validation already passed in C++.
    pub signature_valid: bool,
    /// Transaction gas price.
    pub gas_price: U256,
    /// Minimum gas price from configured genesis hardfork state.
    pub minimum_gas_price: U256,
}

/// Deterministic verify outcome for a single TransactionManager admission transaction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum TransactionManagerVerifyTransactionStatus {
    /// Transaction passed all C++-mirrored admission checks.
    Accepted = 0,
    /// Transaction chain id does not match configured chain id.
    ChainIdMismatch = 1,
    /// Transaction gas exceeds configured Tx max gas limit.
    InvalidGas = 2,
    /// Cornus hardfork gate is active and intrinsic gas was not covered.
    IntrinsicGasNotCovered = 3,
    /// Signature validation failed upstream.
    InvalidSignature = 4,
    /// Gas price is below the minimum required by consensus config.
    GasPriceTooLow = 5,
}

impl TransactionManagerVerifyTransactionStatus {
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Accepted)
    }

    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// TransactionManager::verifyTransaction plan result.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionManagerVerifyTransactionOutcome {
    /// Status selected from `TransactionManagerVerifyTransactionStatus`.
    pub status: TransactionManagerVerifyTransactionStatus,
}

/// C++-originated facts required by TransactionManager::insertTransaction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionManagerInsertTransactionFact {
    /// Transaction hash for input integrity checks.
    pub tx_hash: H256,
    /// Whether this hash is already known in the live transaction pool.
    pub hash_known: bool,
    /// Post-queue insertion status returned from C++ queue insertion.
    pub queue_status: TransactionQueueInsertStatus,
    /// Whether the caller resolved a finalized transaction location before mapping public status.
    pub has_finalized_period: bool,
    /// Finalized location period, used only when `has_finalized_period`.
    pub finalized_period: u64,
}

/// C++-originated facts required before mutating the live transaction queue.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionManagerValidatedInsertFact {
    /// Transaction hash for input integrity checks.
    pub tx_hash: H256,
    /// Transaction nonce.
    pub transaction_nonce: U256,
    /// Transaction cost: value + gas_price * gas_limit.
    pub transaction_cost: U256,
    /// Gas limit declared by the transaction.
    pub gas_limit: u64,
    /// Configured DAG proposal gas limit.
    pub propose_dag_gas_limit: u64,
    /// Whether C++ is allowed to keep non-proposable transactions.
    pub insert_non_proposable: bool,
    /// Whether the hash is already tracked in non-finalized DAG sidecars.
    pub in_non_finalized_cache: bool,
    /// Whether the hash is already tracked in recently-finalized sidecars.
    pub in_recently_finalized_cache: bool,
    /// Whether C++ found a sender account in FinalChain state.
    pub account_found: bool,
    /// Sender account nonce when `account_found` is true.
    pub account_nonce: U256,
    /// Sender account balance when `account_found` is true.
    pub account_balance: U256,
}

/// Rust decision for `TransactionManager::insertValidatedTransaction`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionManagerValidatedInsertPlan {
    /// Status to return directly when `should_insert_queue` is false.
    pub status: TransactionQueueInsertStatus,
    /// True when C++ should call the live transaction queue insertion API.
    pub should_insert_queue: bool,
    /// Proposable flag to pass to the live transaction queue when inserting.
    pub queue_proposable: bool,
    /// True when C++ should emit `transaction_added_` before queue insertion.
    pub emit_transaction_added: bool,
}

/// Deterministic outcome of a transaction insert admission plan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum TransactionManagerInsertTransactionStatus {
    /// Transaction inserted (proposable or non-proposable).
    Accepted = 0,
    /// Transaction already known in the live transaction pool.
    AlreadyKnown = 1,
    /// Transaction already finalized at a known period.
    AlreadyFinalized = 2,
    /// Queue mutation or post-insert state prevented acceptance.
    CouldNotInsert = 3,
}

impl TransactionManagerInsertTransactionStatus {
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Accepted)
    }

    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// TransactionManager::insertTransaction plan result.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionManagerInsertTransactionOutcome {
    /// Outcome status.
    pub status: TransactionManagerInsertTransactionStatus,
    /// Finalized period when `status == AlreadyFinalized`.
    pub finalized_period: Option<u64>,
}

/// Builds a deterministic plan for TransactionManager::verifyTransaction.
pub fn plan_verify_transaction(
    fact: TransactionManagerVerifyTransactionFact,
) -> Result<TransactionManagerVerifyTransactionOutcome> {
    ensure!(
        !fact.tx_hash.is_zero(),
        "verify transaction hash cannot be zero"
    );

    if fact.chain_id != fact.expected_chain_id {
        return Ok(TransactionManagerVerifyTransactionOutcome {
            status: TransactionManagerVerifyTransactionStatus::ChainIdMismatch,
        });
    }

    if fact.max_gas_limit < fact.gas_limit {
        return Ok(TransactionManagerVerifyTransactionOutcome {
            status: TransactionManagerVerifyTransactionStatus::InvalidGas,
        });
    }

    if fact.cornus_active && !fact.intrinsic_gas_covered {
        return Ok(TransactionManagerVerifyTransactionOutcome {
            status: TransactionManagerVerifyTransactionStatus::IntrinsicGasNotCovered,
        });
    }

    if !fact.signature_valid {
        return Ok(TransactionManagerVerifyTransactionOutcome {
            status: TransactionManagerVerifyTransactionStatus::InvalidSignature,
        });
    }

    if fact.gas_price < fact.minimum_gas_price {
        return Ok(TransactionManagerVerifyTransactionOutcome {
            status: TransactionManagerVerifyTransactionStatus::GasPriceTooLow,
        });
    }

    Ok(TransactionManagerVerifyTransactionOutcome {
        status: TransactionManagerVerifyTransactionStatus::Accepted,
    })
}

/// Builds a deterministic plan for TransactionManager::insertTransaction.
///
/// Behavior mirrors the upstream shim shape:
/// - immediate rejection for known hashes
/// - queue status mapping for successful/unsuccessful inserts
/// - finalized-period reason when queue reports `Known` and finalization lookup exists
pub fn plan_insert_transaction(
    fact: TransactionManagerInsertTransactionFact,
) -> Result<TransactionManagerInsertTransactionOutcome> {
    ensure!(
        !fact.tx_hash.is_zero(),
        "insert transaction hash cannot be zero"
    );

    if fact.hash_known {
        return Ok(TransactionManagerInsertTransactionOutcome {
            status: TransactionManagerInsertTransactionStatus::AlreadyKnown,
            finalized_period: None,
        });
    }

    match fact.queue_status {
        TransactionQueueInsertStatus::Inserted => Ok(TransactionManagerInsertTransactionOutcome {
            status: TransactionManagerInsertTransactionStatus::Accepted,
            finalized_period: None,
        }),
        TransactionQueueInsertStatus::InsertedNonProposable => {
            Ok(TransactionManagerInsertTransactionOutcome {
                status: TransactionManagerInsertTransactionStatus::CouldNotInsert,
                finalized_period: None,
            })
        }
        TransactionQueueInsertStatus::Overflow => Ok(TransactionManagerInsertTransactionOutcome {
            status: TransactionManagerInsertTransactionStatus::CouldNotInsert,
            finalized_period: None,
        }),
        TransactionQueueInsertStatus::Known => {
            if fact.has_finalized_period {
                Ok(TransactionManagerInsertTransactionOutcome {
                    status: TransactionManagerInsertTransactionStatus::AlreadyFinalized,
                    finalized_period: Some(fact.finalized_period),
                })
            } else {
                Ok(TransactionManagerInsertTransactionOutcome {
                    status: TransactionManagerInsertTransactionStatus::CouldNotInsert,
                    finalized_period: None,
                })
            }
        }
    }
}

/// Builds a deterministic pre-mutation plan for `insertValidatedTransaction`.
///
/// C++ supplies live cache and account facts while Rust decides whether the
/// transaction is immediately `Known`, should be inserted as proposable, or
/// should be retained only as non-proposable when the caller allows that.
pub fn plan_validated_insert(
    fact: TransactionManagerValidatedInsertFact,
) -> Result<TransactionManagerValidatedInsertPlan> {
    ensure!(
        !fact.tx_hash.is_zero(),
        "validated insert transaction hash cannot be zero"
    );

    if fact.in_non_finalized_cache || fact.in_recently_finalized_cache {
        return Ok(TransactionManagerValidatedInsertPlan {
            status: TransactionQueueInsertStatus::Known,
            should_insert_queue: false,
            queue_proposable: false,
            emit_transaction_added: false,
        });
    }

    let mut proposable = true;
    if fact.account_found {
        if fact.account_nonce > fact.transaction_nonce {
            if !fact.insert_non_proposable {
                return Ok(TransactionManagerValidatedInsertPlan {
                    status: TransactionQueueInsertStatus::Known,
                    should_insert_queue: false,
                    queue_proposable: false,
                    emit_transaction_added: false,
                });
            }
            proposable = false;
        }

        if fact.account_balance < fact.transaction_cost {
            if !fact.insert_non_proposable {
                return Ok(TransactionManagerValidatedInsertPlan {
                    status: TransactionQueueInsertStatus::Known,
                    should_insert_queue: false,
                    queue_proposable: false,
                    emit_transaction_added: false,
                });
            }
            proposable = false;
        }
    } else {
        if !fact.insert_non_proposable {
            return Ok(TransactionManagerValidatedInsertPlan {
                status: TransactionQueueInsertStatus::Known,
                should_insert_queue: false,
                queue_proposable: false,
                emit_transaction_added: false,
            });
        }
        proposable = false;
    }

    if fact.propose_dag_gas_limit < fact.gas_limit {
        if !fact.insert_non_proposable {
            return Ok(TransactionManagerValidatedInsertPlan {
                status: TransactionQueueInsertStatus::Known,
                should_insert_queue: false,
                queue_proposable: false,
                emit_transaction_added: false,
            });
        }
        proposable = false;
    }

    Ok(TransactionManagerValidatedInsertPlan {
        status: if proposable {
            TransactionQueueInsertStatus::Inserted
        } else {
            TransactionQueueInsertStatus::InsertedNonProposable
        },
        should_insert_queue: true,
        queue_proposable: proposable,
        emit_transaction_added: proposable,
    })
}
