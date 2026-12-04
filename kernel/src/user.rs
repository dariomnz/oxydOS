use x86_64::PrivilegeLevel;
use x86_64::VirtAddr;
use x86_64::structures::paging::{FrameAllocator, Mapper, Page, PageTableFlags, Size4KiB};

use crate::gdt::GDT;

/// Where we copy the raw user binary. Any free virtual address works,
/// because the program is position-independent.
pub const USER_CODE_START: u64 = 0x400000;
/// Top of the user stack. The stack grows downwards.
pub const USER_STACK_TOP: u64 = 0x406000;
const USER_STACK_BOTTOM: u64 = USER_STACK_TOP - 0x2000; // two pages

pub fn setup_user_space(
    mapper: &mut impl Mapper<Size4KiB>,
    frame_allocator: &mut impl FrameAllocator<Size4KiB>,
    program: &[u8],
) {
    // U/S = 1, and WRITABLE so we can copy the bytes in.
    let flags =
        PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;

    // --- map and copy the program ---
    let start = Page::containing_address(VirtAddr::new(USER_CODE_START));
    let end = Page::containing_address(VirtAddr::new(USER_CODE_START + program.len() as u64 - 1));
    for page in Page::range_inclusive(start, end) {
        let frame = frame_allocator
            .allocate_frame()
            .expect("out of frames for user code");
        unsafe {
            mapper
                .map_to(page, frame, flags, frame_allocator)
                .expect("failed to map user code page")
                .flush();
        }
    }

    // We are in the same address space, so we can write to the address we
    // just mapped.
    unsafe {
        core::ptr::copy_nonoverlapping(program.as_ptr(), USER_CODE_START as *mut u8, program.len());
    }

    // --- map the user stack ---
    for address in (USER_STACK_BOTTOM..USER_STACK_TOP).step_by(4096) {
        let page = Page::containing_address(VirtAddr::new(address));
        let frame = frame_allocator
            .allocate_frame()
            .expect("out of frames for user stack");
        unsafe {
            mapper
                .map_to(page, frame, flags, frame_allocator)
                .expect("failed to map user stack page")
                .flush();
        }
    }
}

/// Switch to ring 3 and start executing `entry`.
///
/// Returns to the caller once the user program calls the `exit` syscall: the
/// syscall stub restores the kernel stack saved by `enter_user_mode` and
/// returns here, so the kernel can continue running.
pub unsafe fn jump_to_user(entry: u64, stack_top: u64) {
    // The selectors from the GDT have RPL 0. For the iretq frame we need RPL 3.
    let mut cs = GDT.1.user_code_selector;
    cs.set_rpl(PrivilegeLevel::Ring3); // 0x20 -> 0x23
    let mut ss = GDT.1.user_data_selector;
    ss.set_rpl(PrivilegeLevel::Ring3); // 0x18 -> 0x1b

    unsafe {
        enter_user_mode(entry, stack_top, cs.0 as u64, ss.0 as u64);
    }
}

/// The actual privilege switch, in a naked stub so that nothing is pushed on
/// the kernel stack before we save its pointer for the exit path.
/// The C ABI passes the four arguments in RDI, RSI, RDX and RCX. `naked_asm!`
/// has no register operands, so the stub refers to them directly.
#[unsafe(naked)]
unsafe extern "C" fn enter_user_mode(entry: u64, stack_top: u64, cs: u64, ss: u64) {
    core::arch::naked_asm!(
        // At function entry `[rsp]` is the return address into `jump_to_user`.
        // Save the whole stack pointer so the exit path can `ret` to it.
        // `swapgs` is needed to reach the kernel's GS base; swapping back
        // leaves the user with GS.base = 0, as the syscall stub expects.
        "swapgs",
        "mov qword ptr gs:[32], rsp",
        "swapgs",
        // iretq pops in this order: RIP, CS, RFLAGS, RSP, SS.
        // So push in the opposite order:
        "push rcx",   // ss
        "push rsi",   // user stack top
        "push 0x202", // RFLAGS: IF = 1, bit 1 must always be 1
        "push rdx",   // cs
        "push rdi",   // entry point
        "iretq",
    );
}
