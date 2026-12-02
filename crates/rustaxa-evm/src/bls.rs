//! Prepared execution of Taraxa's Ficus and Cacti BLS12-381 precompiles.
//!
//! This module owns the historical address remap, native gas schedule, exact
//! input validation and Go-shaped error surface. Curve arithmetic is composed
//! from the repository-pinned REVM BLS primitives rather than an Ethereum
//! precompile registry. Registry activation remains the caller's decision.
//! Calls are pure and produce no account, raw-storage or log effects.

use revm::precompile::PrecompileHalt;
use rustaxa_types::FinalChainGas;

use crate::contracts::{
    NativeContractFailure, NativeInvocationResult, NativeOutcome, NativePortError, NativeStatus,
    StatelessGasQuote, StatelessInvocation,
};

mod primitives;

use primitives::run_primitive;

const G1_ADD_GAS: u64 = 600;
const G1_MUL_GAS: u64 = 12_000;
const G2_ADD_GAS: u64 = 4_500;
const G2_MUL_GAS: u64 = 55_000;
const PAIRING_BASE_GAS: u64 = 115_000;
const PAIRING_PER_PAIR_GAS: u64 = 23_000;
const MAP_G1_GAS: u64 = 5_500;
const MAP_G2_GAS: u64 = 110_000;

const G1_LENGTH: usize = 128;
const G2_LENGTH: usize = 256;
const SCALAR_LENGTH: usize = 32;
const G1_ADD_INPUT_LENGTH: usize = G1_LENGTH * 2;
const G1_MUL_INPUT_LENGTH: usize = G1_LENGTH + SCALAR_LENGTH;
const G2_ADD_INPUT_LENGTH: usize = G2_LENGTH * 2;
const G2_MUL_INPUT_LENGTH: usize = G2_LENGTH + SCALAR_LENGTH;
const PAIRING_INPUT_LENGTH: usize = G1_LENGTH + G2_LENGTH;
const MAP_G1_INPUT_LENGTH: usize = 64;
const MAP_G2_INPUT_LENGTH: usize = 128;

const MULTIEXP_DISCOUNT: [u64; 128] = [
    1200, 888, 764, 641, 594, 547, 500, 453, 438, 423, 408, 394, 379, 364, 349, 334, 330, 326, 322,
    318, 314, 310, 306, 302, 298, 294, 289, 285, 281, 277, 273, 269, 268, 266, 265, 263, 262, 260,
    259, 257, 256, 254, 253, 251, 250, 248, 247, 245, 244, 242, 241, 239, 238, 236, 235, 233, 232,
    231, 229, 228, 226, 225, 223, 222, 221, 220, 219, 219, 218, 217, 216, 216, 215, 214, 213, 213,
    212, 211, 211, 210, 209, 208, 208, 207, 206, 205, 205, 204, 203, 202, 202, 201, 200, 199, 199,
    198, 197, 196, 196, 195, 194, 193, 193, 192, 191, 191, 190, 189, 188, 188, 187, 186, 185, 185,
    184, 183, 182, 182, 181, 180, 179, 179, 178, 177, 176, 176, 175, 174,
];

/// Taraxa registry epochs which expose BLS12-381 precompiles.
///
/// The type identifies a table shape only. It does not decide which epoch is
/// active at a period; the historical profile classifier supplies that fact.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlsRegistry {
    /// Nine Ficus operations at addresses 11 through 19.
    Ficus,
    /// Seven Cacti operations remapped to addresses 11 through 17.
    Cacti,
}

/// One semantic operation in Taraxa's two historical BLS12-381 registries.
///
/// Addition accepts on-curve points without subgroup checks. Multiplication
/// and multi-exponentiation preserve the same pinned Go behavior. Pairing is
/// the operation which enforces G1 and G2 subgroup membership.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlsPrecompile {
    /// Add two padded G1 points.
    G1Add,
    /// Multiply one padded G1 point by a 256-bit scalar; Ficus only.
    G1Mul,
    /// Sum one or more padded G1 point/scalar products.
    G1MultiExp,
    /// Add two padded G2 points.
    G2Add,
    /// Multiply one padded G2 point by a 256-bit scalar; Ficus only.
    G2Mul,
    /// Sum one or more padded G2 point/scalar products.
    G2MultiExp,
    /// Check a non-empty sequence of G1/G2 pairing pairs.
    Pairing,
    /// Map one padded base-field element to G1.
    MapG1,
    /// Map one padded extension-field element to G2.
    MapG2,
}

impl BlsPrecompile {
    /// Resolves an exact 20-byte address in the selected Taraxa registry.
    ///
    /// Ficus maps all nine variants in enum order to `0x0b..=0x13`. Cacti
    /// omits the two single-multiply variants and maps addition, multi-exp,
    /// pairing and maps to `0x0b..=0x11`. Lookalike addresses with a nonzero
    /// high byte and absent Cacti addresses return `None`.
    pub fn at_address(registry: BlsRegistry, address: [u8; 20]) -> Option<Self> {
        if address[..19] != [0; 19] {
            return None;
        }
        match (registry, address[19]) {
            (BlsRegistry::Ficus, 0x0b) | (BlsRegistry::Cacti, 0x0b) => Some(Self::G1Add),
            (BlsRegistry::Ficus, 0x0c) => Some(Self::G1Mul),
            (BlsRegistry::Ficus, 0x0d) | (BlsRegistry::Cacti, 0x0c) => Some(Self::G1MultiExp),
            (BlsRegistry::Ficus, 0x0e) | (BlsRegistry::Cacti, 0x0d) => Some(Self::G2Add),
            (BlsRegistry::Ficus, 0x0f) => Some(Self::G2Mul),
            (BlsRegistry::Ficus, 0x10) | (BlsRegistry::Cacti, 0x0e) => Some(Self::G2MultiExp),
            (BlsRegistry::Ficus, 0x11) | (BlsRegistry::Cacti, 0x0f) => Some(Self::Pairing),
            (BlsRegistry::Ficus, 0x12) | (BlsRegistry::Cacti, 0x10) => Some(Self::MapG1),
            (BlsRegistry::Ficus, 0x13) | (BlsRegistry::Cacti, 0x11) => Some(Self::MapG2),
            _ => None,
        }
    }

    fn required_gas(self, input: &[u8]) -> Result<FinalChainGas, NativePortError> {
        let gas = match self {
            Self::G1Add => G1_ADD_GAS,
            Self::G1Mul => G1_MUL_GAS,
            Self::G1MultiExp => multiexp_gas(input.len(), G1_MUL_INPUT_LENGTH, G1_MUL_GAS),
            Self::G2Add => G2_ADD_GAS,
            Self::G2Mul => G2_MUL_GAS,
            Self::G2MultiExp => multiexp_gas(input.len(), G2_MUL_INPUT_LENGTH, G2_MUL_GAS),
            Self::Pairing => {
                let pairs = u64::try_from(input.len() / PAIRING_INPUT_LENGTH).map_err(|_| {
                    NativePortError::Infrastructure("BLS pairing input length overflow".into())
                })?;
                pairs
                    .checked_mul(PAIRING_PER_PAIR_GAS)
                    .and_then(|value| value.checked_add(PAIRING_BASE_GAS))
                    .ok_or_else(|| {
                        NativePortError::Infrastructure("BLS pairing gas overflow".into())
                    })?
            }
            Self::MapG1 => MAP_G1_GAS,
            Self::MapG2 => MAP_G2_GAS,
        };
        Ok(gas.into())
    }
}

/// An immutable, single-consumption quote for one exact Taraxa BLS call.
///
/// Preparation binds the registry, address and complete invocation context
/// without curve work. Invocation checks funding before input validation and
/// returns Go-shaped contract failures for funded malformed calls. Backend
/// failures outside the reviewed compatibility set are infrastructure errors.
#[derive(Debug)]
pub struct PreparedBlsCall {
    registry: BlsRegistry,
    invocation: StatelessInvocation,
    primitive: BlsPrecompile,
    quote: StatelessGasQuote,
}

impl PreparedBlsCall {
    /// Selects the exact registry entry and computes Taraxa's native gas quote.
    ///
    /// Multi-exp uses complete element count, returns zero for inputs shorter
    /// than one element, and caps both the count and discount lookup at entry
    /// 128 as the pinned Go code does. Pairing uses complete pair count even
    /// when a trailing remainder will fail during invocation.
    pub fn prepare(
        registry: BlsRegistry,
        invocation: StatelessInvocation,
    ) -> Result<Self, NativePortError> {
        let primitive = BlsPrecompile::at_address(registry, invocation.contract)
            .ok_or_else(|| NativePortError::Domain("unsupported BLS precompile address".into()))?;
        let quote = StatelessGasQuote {
            invocation: invocation.id,
            required_gas: primitive.required_gas(&invocation.input)?,
        };
        Ok(Self {
            registry,
            invocation,
            primitive,
            quote,
        })
    }

    /// Returns the selected table shape without inferring historical activation.
    pub fn registry(&self) -> BlsRegistry {
        self.registry
    }

    /// Borrows the complete invocation bound to this prepared operation.
    pub fn invocation(&self) -> &StatelessInvocation {
        &self.invocation
    }

    /// Returns the semantic operation selected after applying the epoch remap.
    pub fn primitive(&self) -> BlsPrecompile {
        self.primitive
    }

    /// Returns the immutable quote used for admission and result validation.
    pub fn quote(&self) -> StatelessGasQuote {
        self.quote
    }

    /// Executes the prepared BLS primitive once when sufficiently funded.
    ///
    /// Exact lengths are required. Padded field encodings require sixteen zero
    /// top bytes and canonical field values. Infinity is all-zero coordinates.
    /// Addition and multiplication accept on-curve non-subgroup points, while
    /// pairing rejects non-subgroup G1 or G2 points. Successful and failed
    /// calls consume the quote and contain no state effects.
    pub fn invoke(self) -> Result<NativeInvocationResult, NativePortError> {
        if self.invocation.supplied_gas < self.quote.required_gas {
            return Ok(NativeInvocationResult::InsufficientGas {
                required_gas: self.quote.required_gas,
            });
        }

        let result = run_primitive(self.primitive, &self.invocation.input);
        match result {
            Ok(output) => Ok(self.success(output)),
            Err(error) => match compatibility_error(&error) {
                Some(error) => Ok(self.failure(error)),
                None => Err(NativePortError::Infrastructure(format!(
                    "BLS precompile primitive: {error:?}"
                ))),
            },
        }
    }

    fn success(&self, output: Vec<u8>) -> NativeInvocationResult {
        NativeInvocationResult::Completed(NativeOutcome {
            status: NativeStatus::Success,
            gas_used: self.quote.required_gas,
            output,
            account_mutations: Vec::new(),
            raw_mutations: Vec::new(),
            logs: Vec::new(),
            diagnostic: None,
        })
    }

    fn failure(&self, error: &str) -> NativeInvocationResult {
        NativeInvocationResult::Completed(NativeOutcome {
            status: NativeStatus::ContractFailure(NativeContractFailure {
                error: error.into(),
            }),
            gas_used: self.quote.required_gas,
            output: Vec::new(),
            account_mutations: Vec::new(),
            raw_mutations: Vec::new(),
            logs: Vec::new(),
            diagnostic: None,
        })
    }
}

fn multiexp_gas(input_len: usize, element_len: usize, multiplication_gas: u64) -> u64 {
    let count = input_len / element_len;
    if count == 0 {
        return 0;
    }
    let capped = count.min(MULTIEXP_DISCOUNT.len());
    (capped as u64 * multiplication_gas * MULTIEXP_DISCOUNT[capped - 1]) / 1000
}

fn compatibility_error(error: &PrecompileHalt) -> Option<&'static str> {
    match error {
        PrecompileHalt::Bls12381ScalarInputLength
        | PrecompileHalt::Bls12381G1AddInputLength
        | PrecompileHalt::Bls12381G1MsmInputLength
        | PrecompileHalt::Bls12381G2AddInputLength
        | PrecompileHalt::Bls12381G2MsmInputLength
        | PrecompileHalt::Bls12381PairingInputLength
        | PrecompileHalt::Bls12381MapFpToG1InputLength
        | PrecompileHalt::Bls12381MapFp2ToG2InputLength
        | PrecompileHalt::Bls12381FpPaddingLength
        | PrecompileHalt::Bls12381G1PaddingLength
        | PrecompileHalt::Bls12381G2PaddingLength => Some("invalid input length"),
        PrecompileHalt::Bls12381FpPaddingInvalid => Some("invalid field element top bytes"),
        PrecompileHalt::NonCanonicalFp => Some("invalid fp.Element encoding"),
        PrecompileHalt::Bls12381G1NotOnCurve | PrecompileHalt::Bls12381G2NotOnCurve => {
            Some("invalid point: not on curve")
        }
        PrecompileHalt::Bls12381G1NotInSubgroup => Some("g1 point is not on correct subgroup"),
        PrecompileHalt::Bls12381G2NotInSubgroup => Some("g2 point is not on correct subgroup"),
        _ => None,
    }
}
