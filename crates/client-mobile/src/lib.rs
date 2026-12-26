//! Versioned C ABI for the shared projection engine.
mod link;

use pilsner_client_engine::{ClientEngine, MAX_INPUT_BYTES};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

const MAX_HANDLES: usize = 4;
const MAX_RESULT_BYTES: usize = MAX_INPUT_BYTES;
const TIMELINE: u32 = 1;
const WORKSPACE: u32 = 2;

#[derive(Default)]
struct Session {
    engine: ClientEngine,
    result: Option<Vec<u8>>,
}

#[derive(Default)]
struct Registry {
    next: u32,
    sessions: HashMap<u32, Session>,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(|| Mutex::new(Registry::default()));

fn with_registry<T>(f: impl FnOnce(&mut Registry) -> Option<T>) -> T
where
    T: Default,
{
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        f(&mut *REGISTRY.lock().ok()?)
    }))
    .ok()
    .flatten()
    .unwrap_or_default()
}

#[unsafe(no_mangle)]
pub extern "C" fn pilsner_mobile_abi_version() -> u32 {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn pilsner_mobile_create() -> u32 {
    with_registry(|registry| {
        if registry.sessions.len() == MAX_HANDLES {
            return None;
        }
        let id = registry.next.checked_add(1)?;
        registry.next = id;
        registry.sessions.insert(id, Session::default());
        Some(id)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn pilsner_mobile_destroy(handle: u32) {
    with_registry(|registry| registry.sessions.remove(&handle).map(drop));
}

/// Ask the handle to process a request. Returns its response length, or zero on failure.
///
/// # Safety
/// If non-null with a length within the input limit, `input` must point to `length`
/// initialized bytes readable for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pilsner_mobile_process(
    handle: u32,
    operation: u32,
    input: *const u8,
    length: usize,
) -> usize {
    with_registry(|registry| {
        let session = registry.sessions.get_mut(&handle)?;
        session.result = None;
        if input.is_null() || !(1..=MAX_INPUT_BYTES).contains(&length) {
            return None;
        }
        // SAFETY: caller owns a readable buffer of the validated length.
        let input = unsafe { std::slice::from_raw_parts(input, length) };
        let result =
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match operation {
                TIMELINE => ClientEngine::process_timeline(input),
                WORKSPACE => session.engine.process_workspace(input),
                _ => None,
            })) {
                Ok(result) => result?,
                Err(_) => {
                    session.engine = ClientEngine::default();
                    return None;
                }
            };
        if result.len() > MAX_RESULT_BYTES {
            return None;
        }
        let length = result.len();
        session.result = Some(result);
        Some(length)
    })
}

/// Copy and consume the current response. A too-small buffer preserves it for a retry.
///
/// # Safety
/// If non-null and large enough, `output` must point to at least `capacity`
/// writable bytes, exclusive for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pilsner_mobile_take_result(
    handle: u32,
    output: *mut u8,
    capacity: usize,
) -> usize {
    with_registry(|registry| {
        let session = registry.sessions.get_mut(&handle)?;
        let pending = session.result.as_ref()?;
        if output.is_null() || pending.len() > capacity || capacity > MAX_RESULT_BYTES {
            return None;
        }
        // SAFETY: caller owns a writable destination; the source is private Rust memory.
        unsafe { std::ptr::copy_nonoverlapping(pending.as_ptr(), output, pending.len()) };
        let length = pending.len();
        session.result = None;
        Some(length)
    })
}
