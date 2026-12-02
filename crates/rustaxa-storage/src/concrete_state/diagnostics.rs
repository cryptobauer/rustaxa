//! Concrete-state failure context for the synchronous operation owner.

use std::cell::RefCell;
use std::fmt;

use rustaxa_types::concrete_state::ConcreteReadError;

type Failure = (ConcreteReadError, &'static str);

#[derive(Default)]
enum Capture {
    #[default]
    Inactive,
    Active(Option<Failure>),
}

thread_local! {
    static CAPTURE: RefCell<Capture> = const { RefCell::new(Capture::Inactive) };
}

struct CaptureScope(Capture);

impl Drop for CaptureScope {
    fn drop(&mut self) {
        CAPTURE.with(|capture| capture.replace(std::mem::take(&mut self.0)));
    }
}

/// Runs a synchronous owner operation with fixture stderr diagnostics disabled.
/// Returns the recorded operation if its concrete error reaches the owner.
pub fn capture_concrete_failure<T>(
    run: impl FnOnce() -> anyhow::Result<T>,
) -> (anyhow::Result<T>, Option<&'static str>) {
    let _scope = CaptureScope(CAPTURE.with(|capture| capture.replace(Capture::Active(None))));
    let result = run();
    let operation = result
        .as_ref()
        .err()
        .and_then(|error| {
            error
                .chain()
                .find_map(|cause| cause.downcast_ref::<ConcreteReadError>())
        })
        .and_then(|error| {
            CAPTURE.with(|capture| {
                let Capture::Active(last) = &mut *capture.borrow_mut() else {
                    return None;
                };
                let (recorded, operation) = last.take()?;
                (recorded == *error).then_some(operation)
            })
        });
    (result, operation)
}

pub(super) fn io_error(error: impl fmt::Display, operation: &'static str) -> ConcreteReadError {
    let error = ConcreteReadError::Io(error.to_string());
    record(&error, operation);
    error
}

pub(super) fn diagnostic_io(
    error: impl fmt::Display,
    operation: &'static str,
    column: &str,
    key: &str,
) -> ConcreteReadError {
    let concrete = ConcreteReadError::Io(error.to_string());
    diagnostic_error(&concrete, operation, column, key, format_args!("{error}"));
    concrete
}

pub(super) fn diagnostic_error(
    error: &ConcreteReadError,
    operation: &'static str,
    column: &str,
    key: &str,
    detail: fmt::Arguments<'_>,
) {
    let captured = record(error, operation);
    #[cfg(feature = "synthetic-fixtures")]
    if !captured
        && std::env::var_os("RUST_LIB_BACKTRACE").as_deref() == Some(std::ffi::OsStr::new("1"))
    {
        eprintln!("sst_diagnostic operation={operation} column={column} key={key} error={detail}");
    }
    #[cfg(not(feature = "synthetic-fixtures"))]
    let _ = (captured, column, key, detail);
}

fn record(error: &ConcreteReadError, operation: &'static str) -> bool {
    CAPTURE.with(|capture| {
        let mut capture = capture.borrow_mut();
        let Capture::Active(last) = &mut *capture else {
            return false;
        };
        if last.as_ref().is_none_or(|(recorded, _)| recorded != error) {
            *last = Some((error.clone(), operation));
        }
        true
    })
}
