//! Test-only observations of the existing slashing-list read branch.

use rustaxa_types::concrete_state::{ConcreteRead, ConcreteReadError, ConcreteStorageKey};
use std::cell::Cell;
use std::fmt::{self, Write};
use std::marker::PhantomData;
use std::rc::Rc;

const MAX_DETAIL: usize = 1024;
const MAX_VALUE: usize = 128;
#[derive(Clone, Copy)]
struct Hooks {
    active: fn() -> bool,
    event: fn(&str, &str),
    overflow: fn(),
    origin: bool,
}
thread_local! { static HOOKS: Cell<Option<Hooks>> = const { Cell::new(None) }; }
/// Removes one thread-local observer when dropped.
pub struct Guard {
    _same_thread: PhantomData<Rc<()>>,
}
/// Install one observer on the current thread while its collector is active.
pub fn install(
    active: fn() -> bool,
    event: fn(&str, &str),
    overflow: fn(),
    origin: bool,
) -> Result<Guard, &'static str> {
    if !active() {
        return Err("diagnostic collector is not active");
    }
    HOOKS.with(|slot| {
        if slot.get().is_some() {
            return Err("diagnostic observer already installed");
        }
        slot.set(Some(Hooks {
            active,
            event,
            overflow,
            origin,
        }));
        Ok(Guard {
            _same_thread: PhantomData,
        })
    })
}
impl Drop for Guard {
    fn drop(&mut self) {
        HOOKS.with(|slot| slot.set(None));
    }
}
struct Bounded {
    text: String,
}
impl Write for Bounded {
    fn write_str(&mut self, value: &str) -> fmt::Result {
        if value.len() > MAX_DETAIL - self.text.len() {
            return Err(fmt::Error);
        }
        self.text.push_str(value);
        Ok(())
    }
}
pub(super) fn target(address: [u8; 20], key: ConcreteStorageKey) -> bool {
    address[..19] == [0_u8; 19]
        && address[19] == 0xee
        && key.0[..31] == [0_u8; 31]
        && key.0[31] == 2
}
fn active_hooks() -> Option<Hooks> {
    HOOKS
        .with(|slot| slot.get())
        .filter(|hooks| (hooks.active)())
}
fn write_result(hooks: Hooks, branch: &str, result: &impl fmt::Debug) {
    let mut output = Bounded {
        text: String::with_capacity(MAX_DETAIL),
    };
    if write!(&mut output, "scope=active address=00000000000000000000000000000000000000ee key=0000000000000000000000000000000000000000000000000000000000000002 branch={branch} result={result:?}").is_err() {
        (hooks.overflow)();
    } else {
        (hooks.event)("evm_raw_storage", &output.text);
    }
}
pub(super) fn value(branch: &str, value: &ConcreteRead<Vec<u8>>) {
    let Some(hooks) = active_hooks() else {
        return;
    };
    if matches!(value, ConcreteRead::Present(bytes) if bytes.len() > MAX_VALUE) {
        (hooks.overflow)();
        return;
    }
    write_result(hooks, branch, value);
}
pub(super) fn origin(branch: &str, value: &impl fmt::Debug) {
    if let Some(hooks) = active_hooks().filter(|hooks| hooks.origin) {
        write_result(hooks, branch, value);
    }
}
pub(super) fn active() -> bool {
    active_hooks().is_some()
}
pub(super) fn absent_account_raw(overlay: bool, operation: Option<&super::NativeRawOperation>) {
    let Some(hooks) = active_hooks() else {
        return;
    };
    let source = if overlay { "overlay" } else { "backing" };
    let mut output = Bounded {
        text: String::with_capacity(MAX_DETAIL),
    };
    let result = match operation {
        Some(super::NativeRawOperation::Put(value)) => {
            let bytes = value.as_bytes();
            if bytes.len() > MAX_VALUE {
                (hooks.overflow)();
                return;
            }
            write!(
                &mut output,
                "source={source} exists=false raw=put bytes={bytes:?}"
            )
        }
        Some(super::NativeRawOperation::Delete) => {
            write!(&mut output, "source={source} exists=false raw=delete")
        }
        None => write!(&mut output, "source={source} exists=false raw=missing"),
    };
    if result.is_err() {
        (hooks.overflow)();
    } else {
        (hooks.event)("evm_absent_account_raw", &output.text);
    }
}
pub(super) fn error(branch: &str, error: &ConcreteReadError) {
    let Some(hooks) = active_hooks() else {
        return;
    };
    if matches!(error, ConcreteReadError::Corrupt(message) | ConcreteReadError::Io(message) if message.len() > MAX_VALUE)
    {
        (hooks.overflow)();
        return;
    }
    write_result(hooks, branch, error);
}
