use super::*;
use std::cell::RefCell;

thread_local! {static DATA:RefCell<Vec<u8>>=const{RefCell::new(Vec::new())};}

#[unsafe(no_mangle)]
pub extern "C" fn reserve_input(len: u32) -> *mut u8 {
    if len > 16 * 1024 * 1024 {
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
        let Ok(rows) = serde_json::from_slice::<Vec<Value>>(buf) else {
            return 0;
        };
        buf.clear();
        if serde_json::to_writer(&mut *buf, &project(rows)).is_err() {
            return 0;
        }
        buf.len()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn result_bytes() -> *const u8 {
    DATA.with_borrow(|buf| buf.as_ptr())
}
