//! Check that later instruction phases include earlier phases.

use rustaxa_evm::profile::{ExecutionProfile, InstructionPhase};

/// Pins the cumulative phase API while preserving the legacy boolean creator.
#[test]
fn explicit_phase_api_is_cumulative_and_compatible() {
    let californicum = ExecutionProfile::for_phase(InstructionPhase::Californicum);
    let ficus = ExecutionProfile::for_phase(InstructionPhase::Ficus);
    let cacti = ExecutionProfile::for_phase(InstructionPhase::Cacti);

    assert_eq!(ExecutionProfile::new(false), californicum);
    assert_eq!(ExecutionProfile::new(true), cacti);
    assert_eq!(californicum.phase(), InstructionPhase::Californicum);
    assert_eq!(ficus.phase(), InstructionPhase::Ficus);
    assert_eq!(cacti.phase(), InstructionPhase::Cacti);
    assert!(!californicum.ficus());
    assert!(ficus.ficus());
    assert!(cacti.ficus());
    assert!(!californicum.cacti());
    assert!(!ficus.cacti());
    assert!(cacti.cacti());
}
