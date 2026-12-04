#![no_std]
#![no_main]

use user_program::{ERROR, cstr, exit, open, print, read};

#[unsafe(no_mangle)]
pub extern "C" fn _start(argc: usize, argv: *const *const u8) -> ! {
    if argc < 2 {
        print!("usage: cat <file>\n");
        exit(1);
    }

    let name = unsafe { cstr(*argv.add(1)) };
    let fd = open(name);
    if fd == ERROR {
        print!("cat: no such file\n");
        exit(1);
    }

    let mut buf = [0u8; 128];
    loop {
        let n = read(fd, &mut buf);
        if n == 0 {
            break;
        }
        print!("{}", str::from_utf8(&buf[..n]).unwrap_or(""));
    }
    user_program::close(fd);
    exit(0)
}
