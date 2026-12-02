//! Shared concrete database identity and lifecycle facts.
//!
//! These are existing StateAPI contracts shared by FinalChain authorization and
//! concrete storage. They carry facts, not publication authority. Canonical RLP
//! belongs to `codec::rlp::concrete_lifecycle`; callers validate lineage and the
//! application-approved intent before writing.

/// Derives the persisted concrete chain ID from the full genesis configuration hash.
/// The v1 domain bytes precede the 32 genesis bytes in the Keccak-256 input.
pub fn concrete_chain_config_identity(storage_genesis_hash: ethereum_types::H256) -> [u8; 32] {
    use tiny_keccak::{Hasher, Keccak};

    let mut hash = Keccak::v256();
    hash.update(b"rustaxa-final-chain-concrete-chain-identity-v1");
    hash.update(storage_genesis_hash.as_bytes());
    let mut identity = [0; 32];
    hash.finalize(&mut identity);
    identity
}

/// Concrete-root policy and projection codec version accepted by Rust.
pub const FINAL_CHAIN_CONCRETE_PROJECTION_VERSION: u64 = 1;
/// Stable identity of the concrete state database paired with one chain.
///
/// Strict codecs require the supported policy and nonzero database/chain IDs.
/// Construction and `Default` alone do not prove fresh-database ownership or
/// authorize pairing an imported database with an application.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FinalChainConcreteIdentity {
    pub policy_version: u64,
    pub database_id: [u8; 32],
    pub chain_id: [u8; 32],
}

/// Concrete committed or staged state descriptor encoded in StateAPI bytes.
///
/// The period and root are an exact pair. A descriptor neither proves retained
/// history nor authorizes advancing a published head; the lifecycle owner checks
/// consecutive periods and the independently prepared root.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FinalChainConcreteState {
    pub period: u64,
    pub root: [u8; 32],
}

/// Durable exact staged-execution marker owned by StateAPI.
///
/// Binds one next period to its prior state, database identity and execution
/// input digests. The strict decoder checks consecutive periods; the owner must
/// additionally match generation, identity and digests to the accepted plan.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainConcreteExecutionMarker {
    pub identity: FinalChainConcreteIdentity,
    pub generation: u64,
    pub plan_hash: [u8; 32],
    pub period: u64,
    pub prior_state: FinalChainConcreteState,
    pub transactions_hash: [u8; 32],
    pub rewards_hash: [u8; 32],
}

/// Concrete StateAPI provenance for one exact staged or committed plan.
///
/// The committed descriptor and projection/catalog digests bind one generation.
/// Storage persists the application-approved canonical bytes atomically with the
/// descriptor. A well-formed value alone is not approval to commit or publish.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinalChainConcreteStateProvenance {
    pub identity: FinalChainConcreteIdentity,
    pub generation: u64,
    pub plan_hash: [u8; 32],
    pub committed_state: FinalChainConcreteState,
    pub transactions_hash: [u8; 32],
    pub rewards_hash: [u8; 32],
    pub projection_hash: [u8; 32],
    pub catalog_hash: [u8; 32],
}

/// One logical slot identity in the existing monotonic native storage catalog.
///
/// Values are excluded: the catalog records every tracked `(address, key)` even
/// after deletion. Persisted catalogs sort lexicographically and contain no
/// duplicates. Native contract eligibility and monotonic extension are checked
/// by the caller against the approved projection and prior catalog.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ConcreteStorageSlot {
    pub address: [u8; 20],
    pub key: [u8; 32],
}

#[cfg(test)]
mod tests {
    use super::concrete_chain_config_identity;
    use ethereum_types::H256;

    #[test]
    fn concrete_chain_identity_matches_legacy_keccak_vector() {
        let genesis = H256(std::array::from_fn(|i| i as u8));
        // Go's sha3.NewLegacyKeccak256 over the v1 domain and genesis bytes 0 through 31.
        let expected = "45671a8f81209e710455961552adb72c907412175cf306b9715b1c1eca3008f3";
        assert_eq!(
            format!("{:x}", H256(concrete_chain_config_identity(genesis))),
            expected
        );
    }
}
