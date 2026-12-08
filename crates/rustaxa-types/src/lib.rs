//! Domain values shared by the protocol, execution and persistence crates.
//! Codecs define the canonical bytes used for hashing, signing and storage.
//! Decoders and checked constructors report invalid representations to callers.

pub mod codec;
pub mod concrete_lifecycle;
pub mod concrete_state;
mod crypto;
pub mod dag;
pub mod dashboard;
pub mod dashboard_replay;
pub mod ethereum;
pub mod final_chain;
pub mod metrics;
pub mod native_code;
pub mod pbft;
pub mod pillar;
pub mod time;
pub mod transaction;
pub mod validator_signals;

pub use crypto::{address_from_public_key, keccak256, recover_address, recover_public_key};
pub use dag::DagBlock;
pub use final_chain::{
    Account, BlockHeaderContext, DposTokenAmount, DposTokenAmountLengthError,
    DposValidatorMetadata, DposValidatorStake, DposValidatorVoteCount, FINAL_CHAIN_LOG_BLOOM_BYTES,
    FinalChainAccountBalance, FinalChainBlockHeader, FinalChainBlockHeaderBuilder,
    FinalChainBlockNumber, FinalChainCallLog, FinalChainCallOutcome, FinalChainCallRequest,
    FinalChainGas, FinalChainGasPrice, FinalChainGasPriceLengthError, FinalChainLogBloom,
    FinalChainLogBloomLengthError, FinalChainNonce, FinalChainRewardsConfig,
    FinalChainTransactionPosition, FinalChainTransactionValue,
    FinalChainTransactionValueLengthError, FinalizationDagBlock, FinalizationTransaction,
    GenesisAccount, GenesisDposConfig, GenesisValidator, GenesisValidatorMetadata,
    RedelegationCorrection, StoredFinalChainBlockHeader,
};
pub use pbft::PbftBlockMetadata;
pub use pillar::{
    CurrentPillarBlockDataDb, PillarBlock, PillarBlockData, PillarVote, ValidatorVoteCount,
    ValidatorVoteCountChange, decode_optimized_pillar_votes_bundle_rlp,
    encode_optimized_pillar_votes_bundle_rlp,
};
pub use transaction::{
    LegacySystemTransactionInput, LegacyTransactionEnvelope, SYSTEM_ACCOUNT,
    encode_legacy_system_transaction, intrinsic_gas,
};

pub mod evm_correction;
