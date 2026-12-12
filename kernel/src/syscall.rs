use crate::framebuffer;
use crate::fs::File;
use crate::gdt::GDT;
use crate::serial;
use crate::task::keyboard;
use common::Syscall;
use core::arch::naked_asm;
use x86_64::PrivilegeLevel;
use x86_64::VirtAddr;
use x86_64::registers::model_specific::{Efer, EferFlags, KernelGsBase, LStar, SFMask, Star};
use x86_64::registers::rflags::RFlags;

/// Everything we need at the syscall entry, addressed via `gs:[offset]`.
#[repr(C)]
pub struct CpuLocal {
    pub kernel_stack_top: u64,     // gs:0
    pub user_rsp: u64,             // gs:8
    pub user_rip: u64,             // gs:16  (saved RCX)
    pub user_rflags: u64,          // gs:24  (saved R11)
    pub kernel_stack_pointer: u64, // gs:32  (kernel stack to resume after a syscall)
}

pub static mut CPU_LOCAL: CpuLocal = CpuLocal {
    kernel_stack_top: 0,
    user_rsp: 0,
    user_rip: 0,
    user_rflags: 0,
    kernel_stack_pointer: 0,
};

/// The complete state of a suspended user program. Field order matters: the
/// syscall stubs address it using the hard-coded byte offsets below.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserContext {
    pub rax: u64,   // 0
    pub rbx: u64,   // 8
    pub rcx: u64,   // 16
    pub rdx: u64,   // 24
    pub rsi: u64,   // 32
    pub rdi: u64,   // 40
    pub rbp: u64,   // 48
    pub rsp: u64,   // 56
    pub r8: u64,    // 64
    pub r9: u64,    // 72
    pub r10: u64,   // 80
    pub r11: u64,   // 88
    pub r12: u64,   // 96
    pub r13: u64,   // 104
    pub r14: u64,   // 112
    pub r15: u64,   // 120
    pub rip: u64,   // 128
    pub rflags: u64, // 136
    pub cr3: u64,   // 144
}

impl UserContext {
    pub const ZERO: Self = Self {
        rax: 0,
        rbx: 0,
        rcx: 0,
        rdx: 0,
        rsi: 0,
        rdi: 0,
        rbp: 0,
        rsp: 0,
        r8: 0,
        r9: 0,
        r10: 0,
        r11: 0,
        r12: 0,
        r13: 0,
        r14: 0,
        r15: 0,
        rip: 0,
        rflags: 0,
        cr3: 0,
    };
}

/// Written by the syscall stub, read by `UserProgram::poll`. `no_mangle` lets
/// the assembly refer to it by name.
#[unsafe(no_mangle)]
pub static mut USER_CONTEXT: UserContext = UserContext::ZERO;

/// What happened the last time control returned from user mode.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u64)]
pub enum EventKind {
    Syscall = 0,
    Exited = 1,
    Exec = 2,
    Wait = 3,
    Sleep = 4,
}

#[derive(Clone, Copy)]
pub struct SyscallEvent {
    pub kind: EventKind,
    pub number: usize,
    /// Extra argument carried by the event (program id for `wait`,
    /// milliseconds for `sleep`).
    pub arg: usize,
    pub exit_code: usize,
}

static mut LAST_EVENT: SyscallEvent = SyscallEvent {
    kind: EventKind::Syscall,
    number: 0,
    arg: 0,
    exit_code: 0,
};

fn set_event(kind: EventKind, number: usize, arg: usize, exit_code: usize) {
    let event = SyscallEvent {
        kind,
        number,
        arg,
        exit_code,
    };
    unsafe { core::ptr::write_volatile(&raw mut LAST_EVENT, event) };
}

pub fn take_event() -> SyscallEvent {
    unsafe { core::ptr::read_volatile(&raw const LAST_EVENT) }
}

/// The context produced by the most recent entry into or resume of user mode.
pub fn take_context() -> UserContext {
    unsafe { core::ptr::read_volatile(&raw const USER_CONTEXT) }
}

// --- exec arguments, copied into kernel memory by syscall 4 -----------------
pub const MAX_EXEC_NAME: usize = 32;
pub const MAX_EXEC_ARGC: usize = 8;
pub const MAX_EXEC_ARG_LEN: usize = 32;

#[unsafe(no_mangle)]
static mut EXEC_NAME: [u8; MAX_EXEC_NAME] = [0; MAX_EXEC_NAME];
static mut EXEC_NAME_LEN: usize = 0;
static mut EXEC_ARGS: [[u8; MAX_EXEC_ARG_LEN]; MAX_EXEC_ARGC] = [[0; MAX_EXEC_ARG_LEN]; MAX_EXEC_ARGC];
static mut EXEC_ARG_LENS: [usize; MAX_EXEC_ARGC] = [0; MAX_EXEC_ARGC];
static mut EXEC_ARGC: usize = 0;

pub fn exec_name() -> &'static str {
    let len = unsafe { core::ptr::read_volatile(&raw const EXEC_NAME_LEN) };
    let bytes = unsafe { core::slice::from_raw_parts(&raw const EXEC_NAME as *const u8, len) };
    unsafe { core::str::from_utf8_unchecked(bytes) }
}

pub fn exec_args() -> ([&'static str; MAX_EXEC_ARGC], usize) {
    let argc = unsafe { core::ptr::read_volatile(&raw const EXEC_ARGC) };
    let mut result = [""; MAX_EXEC_ARGC];
    for (i, slot) in result.iter_mut().enumerate() {
        let len = unsafe { core::ptr::read_volatile(&raw const EXEC_ARG_LENS[i]) };
        let bytes =
            unsafe { core::slice::from_raw_parts(&raw const EXEC_ARGS[i] as *const u8, len) };
        *slot = unsafe { core::str::from_utf8_unchecked(bytes) };
    }
    (result, argc)
}

// --- open file descriptors -------------------------------------------------
const MAX_FDS: usize = 9; // fd 0 is the keyboard, files use 1..=8

#[derive(Clone, Copy)]
struct OpenFile {
    file: File<'static>,
    cursor: usize,
}

static FDS: spin::Mutex<[Option<OpenFile>; MAX_FDS]> = spin::Mutex::new([None; MAX_FDS]);

const STACK_SIZE: usize = 4096 * 5;
#[repr(align(16))]
#[allow(dead_code)]
struct KernelStack([u8; STACK_SIZE]);
static mut KERNEL_STACK: KernelStack = KernelStack([0; STACK_SIZE]);

pub fn init() {
    // 1. Enable `syscall`/`sysret`.
    unsafe {
        Efer::update(|flags| flags.insert(EferFlags::SYSTEM_CALL_EXTENSIONS));
    }

    // 2. STAR: which segments to load on the way in and out.
    let mut user_cs = GDT.1.user_code_selector;
    user_cs.set_rpl(PrivilegeLevel::Ring3);
    let mut user_ss = GDT.1.user_data_selector;
    user_ss.set_rpl(PrivilegeLevel::Ring3);

    Star::write(user_cs, user_ss, GDT.1.code_selector, GDT.1.data_selector)
        .expect("invalid STAR segment selectors");

    // 3. LSTAR: where `syscall` lands.
    LStar::write(VirtAddr::new(syscall_entry as *const () as usize as u64));

    // 4. SFMASK: clear IF on entry so the handler is not interrupted.
    //    `sysretq` restores the user's original flags from R11.
    SFMask::write(RFlags::INTERRUPT_FLAG);

    // 5. Set up the per-CPU kernel stack. `swapgs` gives us GS access to this.
    unsafe {
        CPU_LOCAL.kernel_stack_top =
            VirtAddr::from_ptr(&raw const KERNEL_STACK).as_u64() + STACK_SIZE as u64;
    }
    KernelGsBase::write(VirtAddr::from_ptr(&raw const CPU_LOCAL));
}

/// Entry stub. Unlike chapter 5 it saves the *whole* user context and always
/// returns into the kernel: the executor decides when to resume the program.
#[unsafe(naked)]
extern "C" fn syscall_entry() -> ! {
    naked_asm!(
        "swapgs",                       // GS.base -> our CPU_LOCAL
        "mov qword ptr gs:[8], rsp",    // save user stack
        "mov qword ptr gs:[16], rcx",   // save user RIP
        "mov qword ptr gs:[24], r11",   // save user RFLAGS
        // Save the registers the handler must not clobber.
        "mov qword ptr [rip + USER_CONTEXT], rax",
        "mov qword ptr [rip + USER_CONTEXT + 8], rbx",
        "mov qword ptr [rip + USER_CONTEXT + 24], rdx",
        "mov qword ptr [rip + USER_CONTEXT + 32], rsi",
        "mov qword ptr [rip + USER_CONTEXT + 40], rdi",
        "mov qword ptr [rip + USER_CONTEXT + 48], rbp",
        "mov qword ptr [rip + USER_CONTEXT + 64], r8",
        "mov qword ptr [rip + USER_CONTEXT + 72], r9",
        "mov qword ptr [rip + USER_CONTEXT + 80], r10",
        "mov qword ptr [rip + USER_CONTEXT + 96], r12",
        "mov qword ptr [rip + USER_CONTEXT + 104], r13",
        "mov qword ptr [rip + USER_CONTEXT + 112], r14",
        "mov qword ptr [rip + USER_CONTEXT + 120], r15",
        // Fill in RSP/RIP/RFLAGS from the GS slots.
        "mov rax, qword ptr gs:[8]",
        "mov qword ptr [rip + USER_CONTEXT + 56], rax",
        "mov rax, qword ptr gs:[16]",
        "mov qword ptr [rip + USER_CONTEXT + 128], rax", // RIP for the next sysretq
        "mov rax, qword ptr gs:[24]",
        "mov qword ptr [rip + USER_CONTEXT + 88], rax",
        // Remember the active address space so `resume` can restore it.
        "mov rax, cr3",
        "mov qword ptr [rip + USER_CONTEXT + 144], rax",
        // Switch to the kernel stack.
        "mov rsp, qword ptr gs:[0]",
        // Shuffle into the C ABI: rdi=number, rsi=a, rdx=b, rcx=c.
        "mov r8, rdx",
        "mov rdx, rsi",
        "mov rsi, rdi",
        "mov rdi, qword ptr [rip + USER_CONTEXT]",
        "mov rcx, r8",
        "call syscall_handler",
        // The handler's return value becomes the context's RAX on resume.
        "mov qword ptr [rip + USER_CONTEXT], rax",
        // Return into the executor's poll.
        "mov rsp, qword ptr gs:[32]",
        "swapgs",                       // give the kernel its GS base back
        "sti",                          // syscall entry cleared IF via SFMASK
        "ret",
    );
}

/// Resume (or start) a user program. Saves the kernel return address, loads a
/// full `UserContext` (including CR3) and enters ring 3 with `sysretq`.
///
/// Control comes back here—as if from an ordinary call—when the program makes
/// its next syscall.
#[unsafe(naked)]
pub unsafe extern "C" fn enter_user(ctx: &UserContext) {
    naked_asm!(
        "swapgs",                          // GS.base -> CPU_LOCAL
        "mov qword ptr gs:[32], rsp",      // kernel stack to return to
        "mov rbx, rdi",                    // keep the context pointer
        "mov rax, qword ptr [rbx + 144]",  // CR3
        "mov cr3, rax",
        "mov r12, qword ptr [rbx + 96]",
        "mov r13, qword ptr [rbx + 104]",
        "mov r14, qword ptr [rbx + 112]",
        "mov r15, qword ptr [rbx + 120]",
        "mov rbp, qword ptr [rbx + 48]",
        "mov rsi, qword ptr [rbx + 32]",
        "mov rdx, qword ptr [rbx + 24]",
        "mov rcx, qword ptr [rbx + 128]",  // RIP for sysretq
        "mov r11, qword ptr [rbx + 88]",   // RFLAGS
        "mov rsp, qword ptr [rbx + 56]",   // user stack
        "mov r8, qword ptr [rbx + 64]",
        "mov r9, qword ptr [rbx + 72]",
        "mov r10, qword ptr [rbx + 80]",
        "mov rdi, qword ptr [rbx + 40]",
        "mov rax, qword ptr [rbx]",
        "mov rbx, qword ptr [rbx + 8]",
        "swapgs",                          // user GS.base = 0
        "sysretq",
    );
}

unsafe fn copy_cstr(src: *const u8, dst: &mut [u8]) {
    for (i, slot) in dst.iter_mut().enumerate() {
        let byte = unsafe { *src.add(i) };
        *slot = byte;
        if byte == 0 {
            break;
        }
    }
}

/// Copy `exec`'s name and NULL-terminated argv array out of user memory *now*,
/// while the caller's page tables are still active. The child's CR3 is loaded
/// during its first poll, which would unmap them.
unsafe fn capture_exec_args(name_ptr: usize, name_len: usize, argv_ptr: usize) {
    let len = name_len.min(MAX_EXEC_NAME - 1);
    let name = unsafe { core::slice::from_raw_parts(name_ptr as *const u8, len) };
    unsafe {
        let dst = &raw mut EXEC_NAME;
        core::ptr::copy_nonoverlapping(name.as_ptr(), dst as *mut u8, len);
        core::ptr::write_volatile(dst.cast::<u8>().add(len), 0);
        core::ptr::write_volatile(&raw mut EXEC_NAME_LEN, len);
    }

    let mut argc = 0;
    if argv_ptr != 0 {
        let pointers = argv_ptr as *const *const u8;
        for i in 0..MAX_EXEC_ARGC {
            let ptr = unsafe { *pointers.add(i) };
            if ptr.is_null() {
                break;
            }
            unsafe {
                copy_cstr(
                    ptr,
                    core::slice::from_raw_parts_mut(
                        &raw mut EXEC_ARGS[i] as *mut u8,
                        MAX_EXEC_ARG_LEN,
                    ),
                );
            }
            let bytes = unsafe { &raw const EXEC_ARGS[i] as *const u8 };
            let mut len = 0;
            while len < MAX_EXEC_ARG_LEN && unsafe { *bytes.add(len) } != 0 {
                len += 1;
            }
            unsafe { core::ptr::write_volatile(&raw mut EXEC_ARG_LENS[i], len) };
            argc += 1;
        }
    }
    unsafe { core::ptr::write_volatile(&raw mut EXEC_ARGC, argc) };
}

#[unsafe(no_mangle)] // called by name from the naked stub
pub extern "C" fn syscall_handler(number: usize, a: usize, b: usize, c: usize) -> usize {
    const ERROR: usize = usize::MAX;
    // Ordinary syscalls just return a result; `exit`, `exec`, `wait` and
    // `sleep` override this.
    set_event(EventKind::Syscall, number, 0, 0);

    let Ok(syscall) = Syscall::try_from(number) else {
        return ERROR;
    };

    match syscall {
        // write(fd, ptr, len)
        Syscall::Write => {
            let bytes = unsafe { core::slice::from_raw_parts(b as *const u8, c) };
            framebuffer::print_bytes(bytes);
            serial::print_bytes(bytes);
            c
        }

        // exit(code)
        Syscall::Exit => {
            set_event(EventKind::Exited, number, 0, a);
            0
        }

        // read(fd, ptr, len)
        Syscall::Read => {
            let buf = unsafe { core::slice::from_raw_parts_mut(b as *mut u8, c) };
            if a == 0 {
                return keyboard::read_input(buf);
            }
            if a >= MAX_FDS {
                return 0;
            }
            let mut fds = FDS.lock();
            match fds[a].as_mut() {
                Some(open) => {
                    let available = open.file.data.len() - open.cursor;
                    let n = c.min(available);
                    buf[..n].copy_from_slice(&open.file.data[open.cursor..open.cursor + n]);
                    open.cursor += n;
                    n
                }
                None => 0,
            }
        }

        // exec(name_ptr, name_len, argv_ptr)
        Syscall::Exec => {
            unsafe { capture_exec_args(a, b, c) };
            set_event(EventKind::Exec, number, 0, 0);
            ERROR
        }

        // wait(id)
        Syscall::Wait => {
            set_event(EventKind::Wait, number, a, 0);
            ERROR
        }

        // sleep(milliseconds)
        Syscall::Sleep => {
            set_event(EventKind::Sleep, number, a, 0);
            ERROR
        }

        // open(name_ptr, name_len)
        Syscall::Open => {
            let raw = unsafe { core::slice::from_raw_parts(a as *const u8, b) };
            let Ok(name) = core::str::from_utf8(raw) else {
                return ERROR;
            };
            let Some(file) = crate::process::filesystem().read_file(name) else {
                return ERROR;
            };
            let mut fds = FDS.lock();
            for fd in 1..MAX_FDS {
                if fds[fd].is_none() {
                    fds[fd] = Some(OpenFile { file, cursor: 0 });
                    return fd;
                }
            }
            ERROR
        }

        // close(fd)
        Syscall::Close => {
            if a < MAX_FDS {
                FDS.lock()[a] = None;
            }
            0
        }

        // list(ptr, len)
        Syscall::List => {
            let buf = unsafe { core::slice::from_raw_parts_mut(a as *mut u8, b) };
            crate::process::filesystem().list(buf)
        }
    }
}
