//! A static Rust executable with line tables and no runtime or dependencies.
#![no_std]
#![no_main]

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {}
}

#[unsafe(no_mangle)]
#[rustfmt::skip] // Keep the prologue and its NOPs on the same source line.
pub extern "C" fn _start() -> ! { unsafe { core::arch::asm!("nop; nop; nop; nop; nop; nop; nop; nop", options(nostack)); }
    // Exit with 42 on Linux x86-64.
    unsafe {
        core::arch::asm!("syscall", in("rax") 60_u64, in("rdi") 42_u64, options(noreturn));
    }
}
