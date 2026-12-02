//! Taraxa VDF and VRF proof generation, verification and sortition.
//! The public adapters preserve protocol proof encodings and difficulty
//! calculations. Consensus supplies the input bytes and selected parameters.

pub mod config;
pub mod hash;
pub mod prover;
pub mod puzzle;
pub mod sortition;
pub mod vdf;
pub mod vdf_sortition;
pub mod verifier;
pub mod vrf;
