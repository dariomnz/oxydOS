use crate::gdt::GDT;
use crate::println;
use crate::serial_println;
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
    pub kernel_stack_pointer: u64, // gs:32  (kernel stack to resume after exit)
    pub user_exited: u64,          // gs:40  (non-zero once the user calls exit)
    pub exit_code: u64,            // gs:48  (status passed to exit)
}

pub static mut CPU_LOCAL: CpuLocal = CpuLocal {
    kernel_stack_top: 0,
    user_rsp: 0,
    user_rip: 0,
    user_rflags: 0,
    kernel_stack_pointer: 0,
    user_exited: 0,
    exit_code: 0,
};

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
    //    The user selectors must have RPL 3.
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

#[unsafe(naked)]
extern "C" fn syscall_entry() -> ! {
    naked_asm!(
        "swapgs",                     // GS.base -> our CPU_LOCAL
        "mov qword ptr gs:[8],  rsp", // save user stack
        "mov qword ptr gs:[16], rcx", // save user RIP
        "mov qword ptr gs:[24], r11", // save user RFLAGS
        "mov rsp, qword ptr gs:[0]",  // switch to kernel stack
        // Shuffle into the C ABI: rdi=number, rsi=arg1, rdx=arg2, rcx=arg3
        "mov r8,  rdx",
        "mov rdx, rsi",
        "mov rsi, rdi",
        "mov rdi, rax",
        "mov rcx, r8",
        "call syscall_handler", // return value in RAX
        // `exit` must never return to the user. Instead, switch back to the
        // kernel stack saved by `jump_to_user` and return into kernel code.
        "cmp qword ptr gs:[40], 0",
        "jne .Lreturn_to_kernel",
        "mov r11, qword ptr gs:[24]", // restore user RFLAGS
        "mov rcx, qword ptr gs:[16]", // restore user RIP
        "mov rsp, qword ptr gs:[8]",  // restore user stack
        "swapgs",                     // give the user its GS base back
        "sysretq",                    // back to ring 3
        ".Lreturn_to_kernel:",
        "mov rsp, qword ptr gs:[32]", // restore the interrupted kernel stack
        "mov qword ptr gs:[40], 0",   // consume the exit request
        "swapgs",                     // restore the kernel's GS base
        "sti",                        // syscall entry cleared IF via SFMASK
        "ret",                        // resume kernel execution after jump_to_user
    );
}

#[unsafe(no_mangle)] // called by name from the naked stub
pub extern "C" fn syscall_handler(number: usize, a: usize, b: usize, c: usize) -> usize {
    match number {
        // write(fd, ptr, len)
        1 => {
            let bytes = unsafe { core::slice::from_raw_parts(b as *const u8, c) };
            let text = core::str::from_utf8(bytes).unwrap_or("<invalid utf-8>");

            // Framebuffer (for `cargo run`) and serial (for `--headless`).
            println!("{}", text);
            serial_println!("{}", text);
            c
        }

        // exit(code)
        2 => {
            println!("user program exited with code {}", a);
            serial_println!("user program exited with code {}", a);

            // Tell the entry stub to switch back to ring 0 instead of
            // restoring the user context with `sysretq`.
            unsafe {
                CPU_LOCAL.exit_code = a as u64;
                CPU_LOCAL.user_exited = 1;
            }
            0
        }

        // Unknown syscall: return an error value the user can recognize.
        _ => usize::MAX,
    }
}
