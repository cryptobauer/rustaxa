//! Pauses one local DAG send boundary in a production-bound test.

use std::cell::RefCell;

type Callback = Box<dyn FnOnce()>;

std::thread_local! {
    static HOOK: RefCell<Option<(u8, Callback)>> = RefCell::new(None);
}

impl super::ConsensusApplicationRuntime {
    pub(crate) fn arm_dag_delivery(stage: u8, callback: impl FnOnce() + 'static) {
        HOOK.with(|slot| {
            let mut pending = slot.borrow_mut();
            assert!(pending.is_none(), "delivery hook is already armed");
            *pending = Some((stage, Box::new(callback)));
        });
    }
}

pub(super) fn run(stage: u8) {
    HOOK.with(|slot| {
        let callback = {
            let mut pending = slot.borrow_mut();
            if pending
                .as_ref()
                .is_some_and(|(expected, _)| *expected == stage)
            {
                pending.take().map(|(_, callback)| callback)
            } else {
                None
            }
        };
        if let Some(callback) = callback {
            callback();
        }
    });
}

impl super::ConsensusApplicationRuntime {
    pub(crate) fn dag_delivery_pending() -> bool {
        HOOK.with(|slot| slot.borrow().is_some())
    }
}
