//! Routes execution reads to a concrete checkpoint or to the overlay above it.
//! The selected view determines whether reads include earlier settled writes.

use super::block_overlay::OverlayView;
use rustaxa_storage::ConcreteExecutionProbeView;
use rustaxa_types::concrete_state::{
    ConcreteAccountRecord, ConcreteRead, ConcreteReadError, ConcreteStateIdentity,
    ConcreteStorageKey, execution::ConcreteExecutionRead,
};

pub(super) enum ProductionView<'a> {
    Concrete(ConcreteExecutionProbeView<'a>),
    Overlay(OverlayView<'a, ConcreteExecutionProbeView<'a>>),
}

type SlotRead = Result<ConcreteRead<Vec<u8>>, ConcreteReadError>;

impl ConcreteExecutionRead for ProductionView<'_> {
    fn identity(&self) -> ConcreteStateIdentity {
        match self {
            Self::Concrete(view) => view.identity(),
            Self::Overlay(view) => view.identity(),
        }
    }

    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        match self {
            Self::Concrete(view) => view.account(address),
            Self::Overlay(view) => view.account(address),
        }
    }

    fn storage(&self, address: [u8; 20], key: ConcreteStorageKey) -> SlotRead {
        match self {
            Self::Concrete(view) => view.storage(address, key),
            Self::Overlay(view) => view.storage(address, key),
        }
    }

    fn ordinary_storage(&self, address: [u8; 20], key: ConcreteStorageKey) -> SlotRead {
        match self {
            Self::Concrete(view) => view.ordinary_storage(address, key),
            Self::Overlay(view) => view.ordinary_storage(address, key),
        }
    }

    fn native_storage(&self, address: [u8; 20], key: ConcreteStorageKey) -> SlotRead {
        match self {
            Self::Concrete(view) => view.native_storage(address, key),
            Self::Overlay(view) => view.native_storage(address, key),
        }
    }

    fn code(&self, hash: [u8; 32]) -> SlotRead {
        match self {
            Self::Concrete(view) => view.code(hash),
            Self::Overlay(view) => view.code(hash),
        }
    }

    fn has_staged_ordinary_storage(&self, address: [u8; 20]) -> bool {
        match self {
            Self::Concrete(view) => view.has_staged_ordinary_storage(address),
            Self::Overlay(view) => view.has_staged_ordinary_storage(address),
        }
    }
}
