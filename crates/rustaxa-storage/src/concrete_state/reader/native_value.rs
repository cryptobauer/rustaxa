//! Checks a physical native storage value against its authenticated trie path.

use super::*;

impl ConcreteStoragePath {
    /// A proof of absence can resolve missing history only for the requested
    /// identity. A membership proof requires the exact physical value.
    pub fn native_value(
        self,
        identity: ConcreteStateIdentity,
        physical: Result<ConcreteRead<Vec<u8>>, ConcreteReadError>,
    ) -> Result<ConcreteRead<Vec<u8>>, ConcreteReadError> {
        match (self, physical) {
            (Self::Member(expected), Ok(ConcreteRead::Present(value))) if expected == value => {
                Ok(ConcreteRead::Present(value))
            }
            (Self::NonMember, Ok(value @ (ConcreteRead::Absent | ConcreteRead::Tombstone))) => {
                Ok(value)
            }
            (Self::NonMember, Err(ConcreteReadError::HistoryUnavailable(missing)))
                if missing == identity =>
            {
                Ok(ConcreteRead::Absent)
            }
            (_, Err(error)) => Err(error),
            _ => Err(ConcreteReadError::Corrupt(
                "Native slot differs from its authenticated storage path".into(),
            )),
        }
    }
}
