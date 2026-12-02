//! Shared FinalChain domain types for account state, block headers, DPoS, and execution.

mod account;
mod dpos;
mod execution;
mod header;

pub use account::{Account, FinalChainAccountBalance, FinalChainNonce, GenesisAccount};
pub use dpos::{
    DposTokenAmount, DposTokenAmountLengthError, DposValidatorMetadata, DposValidatorStake,
    DposValidatorVoteCount, FinalChainRewardsConfig, GenesisDposConfig, GenesisValidator,
    GenesisValidatorMetadata, RedelegationCorrection,
};
pub use execution::{
    FinalChainCallLog, FinalChainCallOutcome, FinalChainCallRequest, FinalChainGas,
    FinalChainGasPrice, FinalChainGasPriceLengthError, FinalChainTransactionPosition,
    FinalChainTransactionValue, FinalChainTransactionValueLengthError, FinalizationDagBlock,
    FinalizationTransaction,
};
pub use header::{
    BlockHeaderContext, FINAL_CHAIN_LOG_BLOOM_BYTES, FinalChainBlockHeader,
    FinalChainBlockHeaderBuilder, FinalChainBlockNumber, FinalChainLogBloom,
    FinalChainLogBloomLengthError, StoredFinalChainBlockHeader,
};
