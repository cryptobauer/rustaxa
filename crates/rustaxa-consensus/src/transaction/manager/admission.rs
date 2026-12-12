//! Verifies transaction policy and plans insertion from known, queue, and account facts.

use super::*;

/// Envelope and chain rules for admission.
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
    /// Finalized height associated with the supplied hardfork rules.
    pub last_block_number: u64,
    /// Whether Cornus hardfork rules are active for this decision.
    pub cornus_active: bool,
    /// Whether the declared gas covers the intrinsic gas requirement.
    pub intrinsic_gas_covered: bool,
    /// Whether signature validation succeeded.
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
    /// The transaction passed the admission checks.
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

/// First failed admission check, or acceptance if all checks pass.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionManagerVerifyTransactionOutcome {
    pub status: TransactionManagerVerifyTransactionStatus,
}

/// Queue and finalization results for the public insertion status.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionManagerInsertTransactionFact {
    /// Transaction hash for input integrity checks.
    pub tx_hash: H256,
    /// Whether this hash is already known in the live transaction pool.
    pub hash_known: bool,
    /// Result of the queue insertion attempt.
    pub queue_status: TransactionQueueInsertStatus,
    /// Whether the caller resolved a finalized transaction location before mapping public status.
    pub has_finalized_period: bool,
    /// Finalized location period, used only when `has_finalized_period`.
    pub finalized_period: u64,
}

/// Cache and account state before queue insertion.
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
    /// Whether the queue may retain a non-proposable transaction.
    pub insert_non_proposable: bool,
    /// Whether the hash is already tracked in non-finalized DAG sidecars.
    pub in_non_finalized_cache: bool,
    /// Whether the hash is already tracked in recently-finalized sidecars.
    pub in_recently_finalized_cache: bool,
    /// Whether FinalChain has a sender account.
    pub account_found: bool,
    /// Sender account nonce when `account_found` is true.
    pub account_nonce: U256,
    /// Sender account balance when `account_found` is true.
    pub account_balance: U256,
}

/// Queue action and event policy for a validated transaction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionManagerValidatedInsertPlan {
    /// Status to return directly when `should_insert_queue` is false.
    pub status: TransactionQueueInsertStatus,
    /// Whether to attempt queue insertion.
    pub should_insert_queue: bool,
    /// Proposable flag to pass to the live transaction queue when inserting.
    pub queue_proposable: bool,
    /// Request an event only if the queue accepts a proposable transaction.
    pub emit_transaction_added: bool,
}

/// Deterministic outcome of a transaction insert admission plan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum TransactionManagerInsertTransactionStatus {
    /// Only a proposable insertion counts as public acceptance.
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

/// Public insertion result with a period only for a known finalized transaction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransactionManagerInsertTransactionOutcome {
    pub status: TransactionManagerInsertTransactionStatus,
    /// Finalized period when `status == AlreadyFinalized`.
    pub finalized_period: Option<u64>,
}

/// Reject a zero hash as invalid input. Otherwise report the first failed
/// check in order of chain ID, gas limit, Cornus intrinsic gas, signature
/// and minimum gas price.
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

/// A known hash takes precedence over all queue results. A non-proposable
/// insertion returns `CouldNotInsert` even if the queue retained the bytes.
/// Only a `Known` queue result with a finalized location reports the period.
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

/// Decide whether to insert a validated transaction. Cache hits bypass the
/// queue. The caller can allow retention of non-proposable transactions.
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
