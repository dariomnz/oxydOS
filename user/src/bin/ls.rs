#![no_std]
#![no_main]

use user_program::{exit, list, println};

#[unsafe(no_mangle)]
pub extern "C" fn _start(_argc: usize, _argv: *const *const u8) -> ! {
    let mut buf = [0u8; 256];
    let n = list(&mut buf);

    let mut start = 0;
    for i in 0..n {
        if buf[i] == 0 {
            println!("{}", str::from_utf8(&buf[start..i]).unwrap_or("?"));
            start = i + 1;
        }
    }
    exit(0)
}
