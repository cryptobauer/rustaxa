//! Integration tests can select trie roots or logical effects on the current thread.
//! The previous selection is restored when the test scope ends, including on unwind.

use anyhow::{Result, bail};
use rustaxa_consensus::concrete_state_projection::FinalChainConcreteProjectionVersion::{
    self, LogicalEffects, TrieRoots,
};

thread_local! {
    static PATH: std::cell::Cell<FinalChainConcreteProjectionVersion> = const { std::cell::Cell::new(LogicalEffects) };
}

pub(super) fn current() -> FinalChainConcreteProjectionVersion {
    PATH.get()
}

pub(crate) fn with_test_execution<T>(name: &str, run: impl FnOnce() -> Result<T>) -> Result<T> {
    let path = match name {
        "v1" => TrieRoots,
        "overlay" => LogicalEffects,
        _ => bail!("Unknown reference execution path"),
    };
    struct Reset(FinalChainConcreteProjectionVersion);
    impl Drop for Reset {
        fn drop(&mut self) {
            PATH.set(self.0);
        }
    }
    let _reset = Reset(PATH.replace(path));
    run()
}
