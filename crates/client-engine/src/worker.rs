use crate::{ClientEngine, MAX_INPUT_BYTES};
use std::cell::RefCell;

thread_local! {
    static DATA: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static ENGINE: RefCell<ClientEngine> = RefCell::default();
}

#[unsafe(no_mangle)]
pub extern "C" fn reserve_input(len: u32) -> *mut u8 {
    if len as usize > MAX_INPUT_BYTES {
        return std::ptr::null_mut();
    }
    DATA.with_borrow_mut(|buf| {
        buf.resize(len as usize, 0);
        buf.as_mut_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn process_page() -> usize {
    DATA.with_borrow_mut(|buf| {
        let Some(output) = ClientEngine::process_timeline(buf) else {
            return 0;
        };
        *buf = output;
        buf.len()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn process_workspace() -> usize {
    DATA.with_borrow_mut(|buf| {
        let Some(output) = ENGINE.with_borrow_mut(|engine| engine.process_workspace(buf)) else {
            return 0;
        };
        *buf = output;
        buf.len()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn result_bytes() -> *const u8 {
    DATA.with_borrow(Vec::as_ptr)
}
