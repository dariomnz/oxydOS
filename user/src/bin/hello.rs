#![no_std]
#![no_main]

use user_program::{exit, println};

#[unsafe(no_mangle)]
pub extern "C" fn _start(_argc: usize, _argv: *const *const u8) -> ! {
    println!("Hello from user space!");
    exit(0)
}
