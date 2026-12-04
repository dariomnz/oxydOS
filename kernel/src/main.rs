#![no_std]
#![no_main]

extern crate alloc;

use bootloader_api::config::{BootloaderConfig, Mapping};
use bootloader_api::{BootInfo, entry_point};
use alloc::boxed::Box;
use core::panic::PanicInfo;
use oxyd_os::framebuffer;
use oxyd_os::fs;
use oxyd_os::process::{self, UserProgram};
use oxyd_os::{QemuExitCode, exit_qemu, hlt_loop, println, serial_println};
use x86_64::VirtAddr;

use oxyd_os::task::keyboard;
use oxyd_os::task::{Task, executor::Executor};

/// Ask the bootloader to map the complete physical memory at a dynamic virtual
/// address. The kernel needs this mapping to walk the page tables.
pub static BOOTLOADER_CONFIG: BootloaderConfig = {
    let mut config = BootloaderConfig::new_default();
    config.mappings.physical_memory = Some(Mapping::Dynamic);
    config
};

entry_point!(kernel_main, config = &BOOTLOADER_CONFIG);

fn kernel_main(boot_info: &'static mut BootInfo) -> ! {
    use oxyd_os::allocator;
    use oxyd_os::memory::{self, BootInfoFrameAllocator};

    // The bootloader v0.11 sets up a pixel framebuffer instead of VGA text
    // mode, so take it from the boot info before using `println!`.
    framebuffer::init(
        boot_info
            .framebuffer
            .take()
            .expect("the bootloader did not provide a framebuffer"),
    );

    println!("Hello World{}", "!");
    oxyd_os::init();

    let physical_memory_offset = boot_info
        .physical_memory_offset
        .into_option()
        .expect("the bootloader did not map the physical memory");
    let phys_mem_offset = VirtAddr::new(physical_memory_offset);
    let mut mapper = unsafe { memory::init(phys_mem_offset) };
    let mut frame_allocator = unsafe { BootInfoFrameAllocator::init(&boot_info.memory_regions) };

    allocator::init_heap(&mut mapper, &mut frame_allocator).expect("heap initialization failed");

    let image: &'static [u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ramdisk.img"));
    let filesystem = fs::FileSystem::new(image).expect("invalid ramdisk image");
    process::init(frame_allocator, filesystem, phys_mem_offset);

    // The kernel main loop stays exactly as in chapter 7. Only the spawned
    // tasks change: the keyboard decoder and one program future.
    let mut executor = Executor::new();
    executor.spawn(Task::new(keyboard::decode_keypresses()));
    executor.spawn(Task::new(async {
        let mut shell = Box::pin(UserProgram::new("shell", &[]));
        let code = shell.as_mut().await;

        // No child may outlive its parent: terminate the whole process tree
        // before shutting the machine down.
        shell.kill_tree();

        serial_println!("shell exited with {}", code);
        let status = if code == 0 {
            QemuExitCode::Success
        } else {
            QemuExitCode::Failed
        };
        exit_qemu(status);
        hlt_loop();
    }));
    executor.run();
}

/// This function is called on panic.
#[cfg(not(test))]
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("{}", info);
    serial_println!("{}", info);
    oxyd_os::hlt_loop();
}
