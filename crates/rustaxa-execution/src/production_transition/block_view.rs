//! Routes execution reads to a concrete checkpoint or to the overlay above it.
//! The selected view determines whether reads include earlier settled writes.

use super::block_overlay::OverlayView;
use rustaxa_storage::ConcreteExecutionProbeView;
use rustaxa_types::concrete_state::{
    ConcreteAccountRecord, ConcreteRead, ConcreteReadError, ConcreteStateIdentity,
    ConcreteStorageKey, execution::ConcreteExecutionRead,
};

pub(super) enum ProductionView<'a> {
    Concrete(ConcreteExecutionProbeView<'a>, LastAccount),
    Overlay(OverlayView<'a, ConcreteExecutionProbeView<'a>>),
}

type SlotRead = Result<ConcreteRead<Vec<u8>>, ConcreteReadError>;

impl ConcreteExecutionRead for ProductionView<'_> {
    fn identity(&self) -> ConcreteStateIdentity {
        match self {
            Self::Concrete(view, _) => view.identity(),
            Self::Overlay(view) => view.identity(),
        }
    }

    fn account(
        &self,
        address: [u8; 20],
    ) -> Result<ConcreteRead<ConcreteAccountRecord>, ConcreteReadError> {
        match self {
            Self::Concrete(view, last) => last.read(address, || view.account(address)),
            Self::Overlay(view) => view.account(address),
        }
    }

    fn storage(&self, address: [u8; 20], key: ConcreteStorageKey) -> SlotRead {
        match self {
            Self::Concrete(view, _) => view.storage(address, key),
            Self::Overlay(view) => view.storage(address, key),
        }
    }

    fn ordinary_storage(&self, address: [u8; 20], key: ConcreteStorageKey) -> SlotRead {
        match self {
            Self::Concrete(view, _) => view.ordinary_storage(address, key),
            Self::Overlay(view) => view.ordinary_storage(address, key),
        }
    }

    fn native_storage(&self, address: [u8; 20], key: ConcreteStorageKey) -> SlotRead {
        match self {
            Self::Concrete(view, _) => view.native_storage(address, key),
            Self::Overlay(view) => view.native_storage(address, key),
        }
    }

    fn code(&self, hash: [u8; 32]) -> SlotRead {
        match self {
            Self::Concrete(view, _) => view.code(hash),
            Self::Overlay(view) => view.code(hash),
        }
    }

    fn has_staged_ordinary_storage(&self, address: [u8; 20]) -> bool {
        match self {
            Self::Concrete(view, _) => view.has_staged_ordinary_storage(address),
            Self::Overlay(view) => view.has_staged_ordinary_storage(address),
        }
    }
}

type Account = ConcreteRead<ConcreteAccountRecord>;
type Address = [u8; 20];

// A view borrows one immutable checkpoint. Applying a phase requires dropping
// the view, so a proved account cannot survive a change of root or history.
#[derive(Default)]
pub(super) struct LastAccount(std::cell::RefCell<Option<(Address, Account)>>);

impl LastAccount {
    fn read(
        &self,
        address: Address,
        fetch: impl FnOnce() -> Result<Account, ConcreteReadError>,
    ) -> Result<Account, ConcreteReadError> {
        if let Some((key, account)) = self.0.borrow().as_ref()
            && *key == address
        {
            return Ok(account.clone());
        }
        let account = fetch()?;
        // Legacy balances and nonces have no fixed width.
        if !matches!(&account, ConcreteRead::Present(row) if row.physical_rlp.len() > 256) {
            self.0.replace(Some((address, account.clone())));
        }
        Ok(account)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_small_proved_records_are_reused() {
        for size in [256, 257] {
            let mut bytes = rlp::RlpStream::new_list(5);
            bytes
                .append_empty_data()
                .append(&vec![1_u8; size - 8])
                .append_empty_data()
                .append_empty_data()
                .append_empty_data();
            let row = rustaxa_storage::decode_physical_account(&bytes.out()).unwrap();
            assert_eq!(row.physical_rlp.len(), size);
            let view = LastAccount::default();
            let calls = std::cell::Cell::new(0);
            let fetch = || {
                calls.set(calls.get() + 1);
                Ok(ConcreteRead::Present(row.clone()))
            };
            let first = view.read([0; 20], fetch).unwrap();
            assert_eq!(view.read([0; 20], fetch).unwrap(), first);
            assert_eq!(calls.get(), if size == 256 { 1 } else { 2 });
        }
    }

    #[test]
    fn account_reuse_is_local_to_one_address_and_view() {
        let view = LastAccount::default();
        let a = [1; 20];
        let b = [2; 20];
        let bad = || Err(ConcreteReadError::Corrupt("bad proof".into()));
        assert_eq!(view.read(a, bad), bad());
        assert_eq!(
            view.read(a, || Ok(ConcreteRead::Absent)),
            Ok(ConcreteRead::Absent)
        );
        assert_eq!(view.read(a, || unreachable!()), Ok(ConcreteRead::Absent));
        assert_eq!(
            view.read(b, || Ok(ConcreteRead::Tombstone)),
            Ok(ConcreteRead::Tombstone)
        );
        assert_eq!(view.read(a, bad), bad());
        assert_eq!(LastAccount::default().read(b, bad), bad());
    }
}
