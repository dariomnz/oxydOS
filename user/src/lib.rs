#![no_std]

//! Small user-space runtime shared by every program on the ramdisk.
//!
//! A program calls the helpers in this crate to talk to the kernel through the
//! `syscall` instruction. The syscall numbers live in the `common` crate; the
//! kernel side of the ABI lives in `kernel/src/syscall.rs`.

use common::Syscall;
use core::{fmt, panic::PanicInfo, time::Duration};

pub const ERROR: usize = usize::MAX;

/// Ask the kernel to do something.
///
/// Syscall ABI:
///   RAX        = syscall number (also receives the return value)
///   RDI/RSI/RDX = arguments 1, 2, 3
///   RCX and R11 are destroyed by `syscall` and are declared as clobbers.
#[inline(always)]
pub unsafe fn syscall(number: Syscall, a: usize, b: usize, c: usize) -> usize {
    let number = number.number();
    let result: usize;
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") number => result,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            lateout("rcx") _, // overwritten with the return RIP
            lateout("r11") _, // overwritten with RFLAGS
            options(nostack),
        );
    }
    result
}

/// Write exactly `bytes` to a file descriptor. fd 1 is the console.
pub fn write(fd: usize, bytes: &[u8]) -> usize {
    unsafe { syscall(Syscall::Write, fd, bytes.as_ptr() as usize, bytes.len()) }
}

/// Non-blocking read. Returns the number of bytes actually read; `0` means
/// "nothing available right now" (the caller is expected to yield and retry).
pub fn read(fd: usize, buf: &mut [u8]) -> usize {
    unsafe { syscall(Syscall::Read, fd, buf.as_mut_ptr() as usize, buf.len()) }
}

/// Leave the process for good.
pub fn exit(code: usize) -> ! {
    unsafe { syscall(Syscall::Exit, code, 0, 0) };
    // `exit` never returns, but the compiler needs a diverging tail.
    loop {
        core::hint::spin_loop();
    }
}

/// Open a ramdisk file by name. Returns a descriptor >= 1, or `ERROR`.
pub fn open(name: &str) -> usize {
    unsafe { syscall(Syscall::Open, name.as_ptr() as usize, name.len(), 0) }
}

/// Close a descriptor returned by `open`.
pub fn close(fd: usize) -> usize {
    unsafe { syscall(Syscall::Close, fd, 0, 0) }
}

/// Fill `buf` with NUL-separated ramdisk file names.
pub fn list(buf: &mut [u8]) -> usize {
    unsafe { syscall(Syscall::List, buf.as_mut_ptr() as usize, buf.len(), 0) }
}

/// Start another program by name without waiting for it.
///
/// Returns the new program's id, which can be passed to [`wait`], or `ERROR` if
/// the program could not be started. `argv` is turned into the C convention the
/// kernel expects: a NULL-terminated array of pointers to NUL-terminated strings.
pub fn exec(name: &str, argv: &[&str]) -> usize {
    let mut pointers: [*const u8; 9] = [core::ptr::null(); 9];
    for (slot, arg) in pointers.iter_mut().zip(argv.iter()) {
        *slot = arg.as_ptr();
    }
    unsafe {
        syscall(
            Syscall::Exec,
            name.as_ptr() as usize,
            name.len(),
            pointers.as_ptr() as usize,
        )
    }
}

/// Wait for the program `id` (returned by [`exec`]) to exit and return its exit
/// status, or `ERROR` if `id` is not a running child of this program.
pub fn wait(id: usize) -> usize {
    unsafe { syscall(Syscall::Wait, id, 0, 0) }
}

/// Suspend the calling process for at least `duration`.
///
/// The kernel timer runs at 100 Hz and rounds up, so the actual sleep can be up
/// to 10 ms longer than requested.
pub fn sleep(duration: Duration) {
    let millis = duration.as_millis();
    let millis = if millis == 0 && !duration.is_zero() {
        1
    } else {
        millis.min(usize::MAX as u128) as usize
    };
    unsafe { syscall(Syscall::Sleep, millis, 0, 0) };
}

/// Turn a pointer to a NUL-terminated byte string into a `&str`.
///
/// # Safety
/// `ptr` must point to a NUL-terminated, valid UTF-8 (in practice ASCII) string
/// in memory that stays alive for the returned reference's lifetime.
pub unsafe fn cstr(ptr: *const u8) -> &'static str {
    let mut len = 0;
    while unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    let bytes = unsafe { core::slice::from_raw_parts(ptr, len) };
    unsafe { core::str::from_utf8_unchecked(bytes) }
}

struct SyscallWriter;
impl fmt::Write for SyscallWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        write(1, s.as_bytes());
        Ok(())
    }
}

#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    use core::fmt::Write;
    let _ = SyscallWriter.write_fmt(args);
}

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => ($crate::_print(format_args!($($arg)*)));
}

#[macro_export]
macro_rules! println {
    () => ($crate::print!("\n"));
    ($($arg:tt)*) => ($crate::print!("{}\n", format_args!($($arg)*)));
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
