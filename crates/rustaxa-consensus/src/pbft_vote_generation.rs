//! Vote generation API and the wallet facts supplied by FinalChain.

pub use crate::pbft::voting::generation::*;
mod wallet_facts;
pub use wallet_facts::{
    PbftFinalChainDposAddressVoteFact, PbftFinalChainDposTotalVoteCountFacts,
    PbftFinalChainDposTotalVoteCountRequest, PbftFinalChainDposWalletAggregateVoteCountFacts,
    PbftFinalChainDposWalletAggregateVoteCountRequest,
    PbftFinalChainDposWalletEligibilityBatchFacts, PbftFinalChainDposWalletEligibilityBatchRequest,
    PbftFinalChainDposWalletEligibilityFacts, PbftFinalChainDposWalletEligibilityRequest,
    PbftFinalChainFact,
};
