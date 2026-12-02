//! Models decoded native DPoS and slashing actions.

use super::*;

#[derive(Clone)]
pub(super) enum DposTransaction {
    /// Fixed-gas delayed eligibility read. Decode failures remain typed so
    /// native execution can charge action gas and publish a failed receipt.
    IsValidatorEligible(std::result::Result<[u8; 20], String>),
    /// Fixed-gas delayed total eligible vote-count read.
    GetTotalEligibleVotesCount,
    /// Fixed-gas delayed per-validator eligible vote-count read.
    GetValidatorEligibleVotesCount(std::result::Result<[u8; 20], String>),
    /// Fixed-gas exact-state validator record read.
    GetValidator(std::result::Result<[u8; 20], String>),
    /// Variable-gas exact-state total principal delegated by one account.
    GetTotalDelegation(std::result::Result<[u8; 20], String>),
    /// Variable-gas exact-state validator delegation page read.
    GetDelegations(std::result::Result<DposDelegationPageRead, String>),
    /// Variable-gas exact-state validator page read.
    GetValidators(std::result::Result<u32, String>),
    /// Fixed-maximum-gas exact-state owner-filtered validator page read.
    GetValidatorsFor(std::result::Result<DposValidatorsForRead, String>),
    /// Variable-gas exact-state V1 undelegation custody page read.
    GetUndelegations(std::result::Result<DposUndelegationPageRead, String>),
    /// Cornus-gated variable-gas exact-state V2 undelegation custody page read.
    GetUndelegationsV2(std::result::Result<DposUndelegationPageRead, String>),
    /// Cornus-gated fixed-gas exact-state V2 undelegation record read.
    GetUndelegationV2(std::result::Result<DposUndelegationV2Read, String>),
    Register(DposRegistration),
    Delegate {
        delegator: [u8; 20],
        validator: [u8; 20],
        amount: Vec<u8>,
    },
    Undelegate {
        delegator: [u8; 20],
        validator: [u8; 20],
        amount: Vec<u8>,
    },
    ConfirmUndelegate {
        delegator: [u8; 20],
        validator: [u8; 20],
    },
    CancelUndelegate {
        delegator: [u8; 20],
        validator: [u8; 20],
    },
    UndelegateV2 {
        delegator: [u8; 20],
        validator: [u8; 20],
        amount: Vec<u8>,
    },
    ConfirmUndelegateV2 {
        delegator: [u8; 20],
        validator: [u8; 20],
        id: u64,
    },
    CancelUndelegateV2 {
        delegator: [u8; 20],
        validator: [u8; 20],
        id: u64,
    },
    Redelegate {
        delegator: [u8; 20],
        from: [u8; 20],
        to: [u8; 20],
        amount: Vec<u8>,
    },
    ClaimRewards {
        delegator: [u8; 20],
        validator: [u8; 20],
    },
    ClaimCommissionRewards {
        owner: [u8; 20],
        validator: [u8; 20],
    },
    SetValidatorInfo {
        owner: [u8; 20],
        validator: [u8; 20],
        description: Vec<u8>,
        endpoint: Vec<u8>,
    },
    SetCommission {
        owner: [u8; 20],
        validator: [u8; 20],
        commission: u16,
    },
    ClaimAllRewards {
        delegator: [u8; 20],
        batch: Option<u32>,
    },
    /// Exact four-byte Phalaenopsis compatibility action that transfers value
    /// into the DPoS escrow account without mutating DPoS snapshot state.
    PhalaenopsisEscrowTransfer,
    MalformedMutation {
        selector: [u8; 4],
    },
    /// Calldata that legacy ABI dispatch rejects before reaching a named DPoS
    /// contract error, such as a missing or unknown selector.
    UnrecognizedInput,
    MethodNotSupported,
}

/// Arguments for one exact V2 undelegation lookup.
#[derive(Clone)]
pub(super) struct DposUndelegationV2Read {
    pub(super) delegator: [u8; 20],
    pub(super) validator: [u8; 20],
    pub(super) id: u64,
}

/// Arguments for one owner-filtered validator page lookup.
#[derive(Clone)]
pub(super) struct DposValidatorsForRead {
    pub(super) owner: [u8; 20],
    pub(super) batch: u32,
}

/// Arguments for one V1 or V2 undelegation custody page.
#[derive(Clone)]
pub(super) struct DposUndelegationPageRead {
    pub(super) delegator: [u8; 20],
    pub(super) batch: u32,
}

/// Arguments for one address-filtered delegation-principal page.
#[derive(Clone)]
pub(super) struct DposDelegationPageRead {
    pub(super) delegator: [u8; 20],
    pub(super) batch: u32,
}

#[derive(Clone)]
pub(super) enum NativeContractTransaction {
    Dpos(DposTransaction),
    Slashing(SlashingTransaction),
}

#[derive(Clone)]
pub(super) enum SlashingTransaction {
    CommitDoubleVotingProof(Box<std::result::Result<VerifiedLegacyDoubleVotingProof, String>>),
    GetJailBlock(std::result::Result<[u8; 20], String>),
    GetJailedValidators,
    MethodNotSupported,
}

/// DPoS validator registration decoded from the Rust-supported contract subset.
///
/// This carries the deterministic validation and state inputs needed by FinalChain:
/// validator identity and proof, owner metadata, VRF key, and the caller-funded initial stake.
#[derive(Clone)]
pub(super) struct DposRegistration {
    pub(super) validator: [u8; 20],
    pub(super) stake: Vec<u8>,
    pub(super) vrf_key: Vec<u8>,
    pub(super) proof: Vec<u8>,
    pub(super) metadata: DposValidatorMetadata,
}
