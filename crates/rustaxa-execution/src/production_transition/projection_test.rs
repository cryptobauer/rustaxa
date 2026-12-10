use std::cell::Cell;

#[derive(Clone, Copy)]
struct Observation {
    scalar: bool,
    reused: u64,
}

thread_local! {
    static CURRENT: Cell<Option<Observation>> = const { Cell::new(None) };
}

pub(crate) fn scalar() -> bool {
    CURRENT.get().is_some_and(|observation| observation.scalar)
}

pub(crate) fn record_reuse(reused: u64) {
    if let Some(mut observation) = CURRENT.get() {
        observation.reused += reused;
        CURRENT.set(Some(observation));
    }
}

pub(crate) fn prepare<T>(scalar: bool, prepare: impl FnOnce() -> T) -> (T, u64) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            CURRENT.set(None);
        }
    }
    assert!(CURRENT.get().is_none());
    CURRENT.set(Some(Observation { scalar, reused: 0 }));
    let _reset = Reset;
    let result = prepare();
    (result, CURRENT.get().unwrap().reused)
}
