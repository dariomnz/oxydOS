#![no_std]
#![no_main]

use core::panic::PanicInfo;

/// Ask the kernel to do something.
///
/// Syscall ABI:
///   RAX      = syscall number (also receives the return value)
///   RDI/RSI/RDX = arguments 1, 2, 3
///   RCX and R11 are destroyed by `syscall` and must be declared as clobbers
unsafe fn syscall(number: usize, a: usize, b: usize, c: usize) -> usize {
    let result: usize;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") number => result,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            lateout("rcx") _,   // overwritten with the return RIP
            lateout("r11") _,   // overwritten with RFLAGS
            options(nostack),
        );
    }
    result
}

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    let message = b"Hello from user space!\n";

    // syscall 1 = write(fd, ptr, len). fd 1 means "screen".
    unsafe { syscall(1, 1, message.as_ptr() as usize, message.len()) };

    // syscall 2 = exit(code).
    unsafe { syscall(2, 0, 0, 0) };

    // `exit` never returns, but the compiler needs this:
    loop {
        core::hint::spin_loop();
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
