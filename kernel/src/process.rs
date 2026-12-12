//! Run user programs as `Future`s polled by the kernel executor.
//!
//! A program's `poll` enters ring 3; the syscall stub always comes back to the
//! kernel, so every syscall is a yield point. The executor can then poll the
//! keyboard task before resuming the program.

use crate::fs::{File, FileSystem};
use crate::memory::BootInfoFrameAllocator;
use crate::syscall::{self, EventKind, MAX_EXEC_ARGC, SyscallEvent, UserContext};
use crate::timer;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use core::cell::UnsafeCell;
use core::future::Future;
use core::pin::Pin;
use core::sync::atomic::{AtomicUsize, Ordering};
use core::task::{Context, Poll};
use x86_64::VirtAddr;
use x86_64::registers::control::Cr3;
use x86_64::structures::paging::{FrameAllocator, Mapper, OffsetPageTable, Page, PageTable, PageTableFlags, PhysFrame};

/// Where the flat binary of every program is mapped.
pub const USER_CODE_START: u64 = 0x400000;
/// Top of the two-page user stack. Kept well above the largest program image,
/// which is mapped starting at `USER_CODE_START`.
pub const USER_STACK_TOP: u64 = 0x420000;
const USER_STACK_BOTTOM: u64 = USER_STACK_TOP - 0x2000;
const PAGE_SIZE: u64 = 4096;

/// Kernel resources shared by all program futures. The executor is
/// single-threaded and interrupt handlers never touch these, so no lock is
/// necessary; `UnsafeCell` just lets us store them in a `static`.
struct KernelState {
    frame_allocator: UnsafeCell<Option<BootInfoFrameAllocator>>,
    filesystem: UnsafeCell<Option<FileSystem>>,
    phys_mem_offset: UnsafeCell<VirtAddr>,
}

unsafe impl Sync for KernelState {}

static KERNEL_STATE: KernelState = KernelState {
    frame_allocator: UnsafeCell::new(None),
    filesystem: UnsafeCell::new(None),
    phys_mem_offset: UnsafeCell::new(VirtAddr::new(0)),
};

pub fn init(
    frame_allocator: BootInfoFrameAllocator,
    filesystem: FileSystem,
    phys_mem_offset: VirtAddr,
) {
    unsafe {
        core::ptr::write(KERNEL_STATE.frame_allocator.get(), Some(frame_allocator));
        core::ptr::write(KERNEL_STATE.filesystem.get(), Some(filesystem));
        core::ptr::write(KERNEL_STATE.phys_mem_offset.get(), phys_mem_offset);
    }
}

pub fn filesystem() -> &'static FileSystem {
    unsafe { (*KERNEL_STATE.filesystem.get()).as_ref().unwrap() }
}

fn frame_allocator() -> &'static mut BootInfoFrameAllocator {
    unsafe { (*KERNEL_STATE.frame_allocator.get()).as_mut().unwrap() }
}

fn phys_mem_offset() -> VirtAddr {
    unsafe { core::ptr::read(KERNEL_STATE.phys_mem_offset.get()) }
}

/// Map one page in a program's page tables, allocating its backing frame from
/// the bootloader's frame allocator.
fn map_page(
    child: &mut OffsetPageTable<'static>,
    allocator: &mut BootInfoFrameAllocator,
    address: u64,
    flags: PageTableFlags,
) -> PhysFrame {
    let page = Page::containing_address(VirtAddr::new(address));
    let frame = allocator.allocate_frame().expect("out of frames for user code");
    unsafe {
        child
            .map_to(page, frame, flags, allocator)
            .expect("failed to map user page")
            .flush();
    }
    frame
}

/// Copy bytes into a frame through the kernel's physical-memory mapping. The
/// child's page tables are not active yet, so this is the only way to write to
/// a page we just mapped for it.
fn write_frame(offset: VirtAddr, frame: PhysFrame, page_offset: usize, data: &[u8]) {
    let destination = (offset + frame.start_address().as_u64() + page_offset as u64)
        .as_mut_ptr::<u8>();
    unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), destination, data.len()) };
}

/// Write to an address in the child's stack, which consists of two known
/// frames. Handles data crossing the page boundary.
fn write_stack(offset: VirtAddr, frames: &[PhysFrame], address: u64, mut data: &[u8]) {
    while !data.is_empty() {
        let page_start = address & !(PAGE_SIZE - 1);
        let index = ((page_start - USER_STACK_BOTTOM) / PAGE_SIZE) as usize;
        let page_offset = (address - page_start) as usize;
        let count = data.len().min(PAGE_SIZE as usize - page_offset);
        write_frame(offset, frames[index], page_offset, &data[..count]);
        data = &data[count..];
    }
}

/// Build a fresh address space for a program and prepare its initial context.
fn build_context(file: &File<'static>, argv: &[&str]) -> UserContext {
    let offset = phys_mem_offset();
    let allocator = frame_allocator();

    // A new PML4 with the kernel's mappings copied over, so kernel code (and
    // the heap and framebuffer) keeps working after CR3 is reloaded.
    let pml4_frame = allocator.allocate_frame().expect("out of frames for PML4");
    let pml4_virt = offset + pml4_frame.start_address().as_u64();
    // Reused frames are not guaranteed to be empty: clear the table first.
    unsafe { core::ptr::write_bytes(pml4_virt.as_mut_ptr::<u8>(), 0, 4096) };
    let new_pml4 = unsafe { &mut *pml4_virt.as_mut_ptr::<PageTable>() };
    let (current_pml4_frame, _) = Cr3::read();
    let current_pml4 =
        unsafe { &*(offset + current_pml4_frame.start_address().as_u64()).as_ptr::<PageTable>() };
    // This bootloader maps the kernel (and the physical-memory window) at
    // 0x1000_0000_0000, i.e. PML4 index 2 rather than the conventional higher
    // half. Copy every entry except index 0, which is where user space lives.
    for i in 1..512 {
        new_pml4[i] = current_pml4[i].clone();
    }
    let mut child = unsafe { OffsetPageTable::new(new_pml4, offset) };

    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;

    // Map and copy the flat binary at USER_CODE_START.
    let mut address = USER_CODE_START;
    let mut remaining = file.data;
    while !remaining.is_empty() {
        let frame = map_page(&mut child, allocator, address, flags);
        let page_offset = (address & (PAGE_SIZE - 1)) as usize;
        let count = remaining.len().min(PAGE_SIZE as usize - page_offset);
        write_frame(offset, frame, page_offset, &remaining[..count]);
        address += count as u64;
        remaining = &remaining[count..];
    }

    // Two stack pages.
    let stack_frames = [
        allocator.allocate_frame().expect("out of frames for user stack"),
        allocator.allocate_frame().expect("out of frames for user stack"),
    ];
    for (i, frame) in stack_frames.iter().enumerate() {
        let address = USER_STACK_BOTTOM + i as u64 * PAGE_SIZE;
        let page = Page::containing_address(VirtAddr::new(address));
        unsafe {
            child
                .map_to(page, *frame, flags, allocator)
                .expect("failed to map user stack page")
                .flush();
        }
    }

    // C-style argv: strings near the top of the stack, then a NULL-terminated
    // pointer array below them. RSP sits below the whole array so pushes cannot
    // overwrite it.
    let mut cursor = USER_STACK_TOP;
    let mut pointers = [0u64; MAX_EXEC_ARGC + 1];
    let argc = argv.len().min(MAX_EXEC_ARGC);
    for (i, arg) in argv.iter().take(MAX_EXEC_ARGC).enumerate() {
        cursor -= arg.len() as u64 + 1;
        write_stack(offset, &stack_frames, cursor, arg.as_bytes());
        write_stack(offset, &stack_frames, cursor + arg.len() as u64, &[0]);
        pointers[i] = cursor;
    }
    cursor = (cursor - ((argc as u64 + 1) * 8)) & !7;
    for i in 0..argc {
        write_stack(offset, &stack_frames, cursor + i as u64 * 8, &pointers[i].to_le_bytes());
    }
    write_stack(offset, &stack_frames, cursor + argc as u64 * 8, &0u64.to_le_bytes());

    UserContext {
        rax: 0,
        rbx: 0,
        rcx: 0,
        rdx: 0,
        rsi: cursor,
        rdi: argc as u64,
        rbp: 0,
        rsp: (cursor - 16) & !7,
        r8: 0,
        r9: 0,
        r10: 0,
        r11: 0,
        r12: 0,
        r13: 0,
        r14: 0,
        r15: 0,
        rip: USER_CODE_START + file.entry_offset,
        rflags: 0x202, // IF = 1, and bit 1 is always set
        cr3: pml4_frame.start_address().as_u64(),
    }
}

/// Build a new address space, enter user mode and return with the context that
/// the first syscall saved.
pub fn start(name: &str, argv: &[&str]) -> UserContext {
    let file = filesystem()
        .read_file(name)
        .unwrap_or_else(|| panic!("program not found on ramdisk: {name}"));
    let ctx = build_context(&file, argv);
    unsafe { syscall::enter_user(&ctx) };
    syscall::take_context()
}

/// Load a saved context and run until the next syscall.
pub fn resume(ctx: &UserContext) -> UserContext {
    unsafe { syscall::enter_user(ctx) };
    syscall::take_context()
}

/// Identifier returned by `exec` and accepted by `wait`.
pub type ProgramId = usize;

fn next_program_id() -> ProgramId {
    static NEXT_ID: AtomicUsize = AtomicUsize::new(1);
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy)]
enum State {
    NotStarted,
    InUser { ctx: UserContext },
    Waiting { ctx: UserContext, child: ProgramId },
    Sleeping { ctx: UserContext, until: u64 },
}

/// A program started by `exec`, together with its exit status once it finishes.
struct Child {
    program: Pin<Box<UserProgram>>,
    status: Option<usize>,
}

/// One user program, polled by the executor. `exec` starts a detached child
/// future; the parent keeps running and can later `wait` for it by id. Children
/// are polled from their parent so no changes to `Executor` are needed.
pub struct UserProgram {
    id: ProgramId,
    name: &'static str,
    argv: [&'static str; MAX_EXEC_ARGC],
    argc: usize,
    state: State,
    children: BTreeMap<ProgramId, Child>,
}

impl UserProgram {
    pub fn new(name: &'static str, argv: &[&'static str]) -> Self {
        let mut slots = [""; MAX_EXEC_ARGC];
        let argc = argv.len().min(MAX_EXEC_ARGC);
        slots[..argc].copy_from_slice(&argv[..argc]);
        Self {
            id: next_program_id(),
            name,
            argv: slots,
            argc,
            state: State::NotStarted,
            children: BTreeMap::new(),
        }
    }

    /// Poll every running child, recording the exit status of the ones that
    /// finish. An exiting child takes its own descendants down with it.
    fn poll_children(&mut self, cx: &mut Context<'_>) {
        let name = self.name;
        for (&id, child) in self.children.iter_mut() {
            if child.status.is_some() {
                continue;
            }
            if let Poll::Ready(code) = child.program.as_mut().poll(cx) {
                crate::serial_println!("{}: child {} exited with {}", name, id, code);
                child.program.as_mut().get_mut().kill_tree();
                child.status = Some(code);
            }
        }
    }

    /// Remove a child that has already exited and return its status. Running or
    /// unknown children yield `None`.
    fn take_exited_child(&mut self, id: ProgramId) -> Option<usize> {
        if self.children.get(&id)?.status.is_some() {
            self.children.remove(&id).unwrap().status
        } else {
            None
        }
    }

    /// Turn the event left by the syscall stub into a `Poll`.
    fn handle_event(
        &mut self,
        ctx: UserContext,
        event: SyscallEvent,
        cx: &mut Context<'_>,
    ) -> Poll<usize> {
        match event.kind {
            EventKind::Exited => Poll::Ready(event.exit_code),

            EventKind::Exec => {
                let name = syscall::exec_name();
                let (args, argc) = syscall::exec_args();
                let mut ctx = ctx;
                match filesystem().read_file(name) {
                    Some(_) => {
                        let child = UserProgram::new(name, &args[..argc]);
                        let id = child.id;
                        self.children.insert(
                            id,
                            Child {
                                program: Box::pin(child),
                                status: None,
                            },
                        );
                        // Return the new program's id; the caller keeps running
                        // and can wait for it later.
                        ctx.rax = id as u64;
                    }
                    None => ctx.rax = u64::MAX,
                }
                self.resume(ctx, cx)
            }

            EventKind::Wait => {
                let id = event.arg;
                let mut ctx = ctx;
                if let Some(code) = self.take_exited_child(id) {
                    ctx.rax = code as u64;
                    return self.resume(ctx, cx);
                }
                if self.children.contains_key(&id) {
                    // Block until the child finishes. The child wakes us on its
                    // next syscall (and on exit), so we do not self-wake here.
                    self.state = State::Waiting { ctx, child: id };
                    Poll::Pending
                } else {
                    ctx.rax = u64::MAX;
                    self.resume(ctx, cx)
                }
            }

            EventKind::Sleep => {
                let now = timer::ticks();
                let until = now.saturating_add(timer::ms_to_ticks(event.arg as u64));
                let mut ctx = ctx;
                if until <= now {
                    // Zero-length sleep: return without blocking.
                    ctx.rax = 0;
                    return self.resume(ctx, cx);
                }
                self.state = State::Sleeping { ctx, until };
                // The timer interrupt wakes us on the next tick. Since we do not
                // self-wake here, the executor really sleeps until then.
                timer::register_sleeper(cx.waker());
                Poll::Pending
            }

            // Ordinary syscalls already carry their result in ctx.rax.
            EventKind::Syscall => self.resume(ctx, cx),
        }
    }

    /// Remember a context and ask the executor to poll us again.
    fn resume(&mut self, ctx: UserContext, cx: &mut Context<'_>) -> Poll<usize> {
        self.state = State::InUser { ctx };
        cx.waker().wake_by_ref();
        Poll::Pending
    }

    /// Terminate this program and its whole subtree. Dropping the children map
    /// recursively drops every descendant, whose own `Drop` does the same.
    pub fn kill_tree(&mut self) {
        let name = self.name;
        for (&id, child) in self.children.iter() {
            crate::serial_println!(
                "{}: terminating child {} ({})",
                name,
                child.program.name,
                id
            );
        }
        self.children.clear();
        self.state = State::NotStarted;
    }
}

impl Drop for UserProgram {
    fn drop(&mut self) {
        // A task removed by the executor must not leave live grandchildren
        // behind: dropping the nested futures kills the whole tree.
        self.kill_tree();
    }
}

impl Future for UserProgram {
    type Output = usize;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<usize> {
        let this = self.get_mut(); // UserProgram is Unpin

        // Detached children make progress whenever their parent is polled. Any
        // child that yields wakes this parent through `cx`, and a blocked
        // `wait` below turns the recorded status into a normal syscall return.
        this.poll_children(cx);

        if let State::Waiting { child, .. } = this.state {
            match this.take_exited_child(child) {
                Some(code) => {
                    let mut ctx = match this.state {
                        State::Waiting { ctx, .. } => ctx,
                        _ => unreachable!(),
                    };
                    ctx.rax = code as u64;
                    this.state = State::InUser { ctx };
                }
                None => return Poll::Pending,
            }
        }

        if let State::Sleeping { until, .. } = this.state {
            if timer::ticks() >= until {
                let mut ctx = match this.state {
                    State::Sleeping { ctx, .. } => ctx,
                    _ => unreachable!(),
                };
                ctx.rax = 0;
                this.state = State::InUser { ctx };
            } else {
                // Re-register: `AtomicWaker::wake` consumes the waker each tick.
                timer::register_sleeper(cx.waker());
                return Poll::Pending;
            }
        }

        match &this.state {
            State::NotStarted => {
                let (name, argv, argc) = (this.name, this.argv, this.argc);
                let ctx = start(name, &argv[..argc]);
                let event = syscall::take_event();
                this.handle_event(ctx, event, cx)
            }
            State::InUser { .. } => {
                let ctx = match &this.state {
                    State::InUser { ctx } => *ctx,
                    _ => unreachable!(),
                };
                let ctx = resume(&ctx);
                let event = syscall::take_event();
                this.handle_event(ctx, event, cx)
            }
            State::Waiting { .. } | State::Sleeping { .. } => unreachable!(),
        }
    }
}
