//! Borrow the process arguments so config can erase command-line keys.

use std::ffi::{CStr, c_char, c_int};
#[cfg(not(target_os = "macos"))]
use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering};

#[cfg(not(target_os = "macos"))]
static COUNT: AtomicI32 = AtomicI32::new(0);
#[cfg(not(target_os = "macos"))]
static WORDS: AtomicPtr<*mut c_char> = AtomicPtr::new(std::ptr::null_mut());

// GNU libc passes the original argc and argv to init-array callbacks.
#[cfg(not(target_os = "macos"))]
#[used]
#[unsafe(link_section = ".init_array")]
static CAPTURE: extern "C" fn(c_int, *mut *mut c_char) = capture;

#[cfg(not(target_os = "macos"))]
extern "C" fn capture(count: c_int, words: *mut *mut c_char) {
    WORDS.store(words, Ordering::Relaxed);
    COUNT.store(count, Ordering::Release);
}

#[cfg(not(target_os = "macos"))]
fn take_arguments() -> (c_int, *mut *mut c_char) {
    let count = COUNT.load(Ordering::Acquire);
    let words = WORDS.swap(std::ptr::null_mut(), Ordering::Relaxed);
    (count, words)
}

#[cfg(target_os = "macos")]
fn take_arguments() -> (c_int, *mut *mut c_char) {
    // SAFETY: Darwin provides initialized argc and argv slots for the process lifetime.
    unsafe { (*libc::_NSGetArgc(), *libc::_NSGetArgv()) }
}

/// Calls the configuration resolver with the original, writable argv bytes.
///
/// # Safety
///
/// Call once on the main thread. No other code may read the arguments during the call.
pub unsafe fn with_arguments<R>(resolve: impl FnOnce(&mut [&mut [u8]]) -> R) -> R {
    let (count, words) = take_arguments();
    assert!(
        count > 0 && !words.is_null(),
        "process arguments unavailable"
    );
    // SAFETY: The platform supplies count disjoint, writable, NUL-terminated strings
    // for the process lifetime. The resolver cannot retain the borrowed bytes.
    let mut arguments = unsafe {
        std::slice::from_raw_parts(words, count as usize)[1..]
            .iter()
            .map(|&word| {
                let len = CStr::from_ptr(word).to_bytes().len();
                std::slice::from_raw_parts_mut(word.cast::<u8>(), len)
            })
            .collect::<Vec<_>>()
    };
    resolve(&mut arguments)
}
