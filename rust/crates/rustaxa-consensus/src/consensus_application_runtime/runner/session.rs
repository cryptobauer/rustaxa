//! Discards the exact manager session when a runtime tick ends.

use super::*;

pub(super) struct RuntimeSessionGuard<'a> {
    pub(super) pbft: &'a PbftService,
    pub(super) composition: &'a ApplicationComposition,
    pub(super) identity: crate::pbft_service::OwnedRuntimeSession,
    pub(super) discarded: Cell<bool>,
}

impl RuntimeSessionGuard<'_> {
    pub(super) fn discard(&self) -> Result<()> {
        let _operation = self.composition.mutation()?;
        ensure!(
            self.pbft.discard_owned_runtime_session(&self.identity),
            "CONSENSUS_RUNTIME_SESSION_REPLACED"
        );
        self.discarded.set(true);
        Ok(())
    }
}

impl Drop for RuntimeSessionGuard<'_> {
    fn drop(&mut self) {
        if !self.discarded.get() {
            if let Ok(_operation) = self.composition.mutation() {
                self.pbft.discard_owned_runtime_session(&self.identity);
            }
        }
    }
}
