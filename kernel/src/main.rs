#![no_std]
#![no_main]

use bootloader_api::config::{BootloaderConfig, Mapping};
use bootloader_api::{BootInfo, entry_point};
use core::panic::PanicInfo;
use oxyd_os::framebuffer;
use oxyd_os::fs;
use oxyd_os::user;
use oxyd_os::{println, serial_println};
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
    let program = filesystem
        .read_file("hello")
        .expect("file 'hello' not found on ramdisk");

    user::setup_user_space(&mut mapper, &mut frame_allocator, program);
    unsafe {
        user::jump_to_user(
            user::USER_CODE_START + filesystem.entry_offset(),
            user::USER_STACK_TOP,
        );
    }

    // The user program called `exit` and control came back to the kernel, so
    // resume the normal kernel work loop.
    oxyd_os::serial_println!("back in kernel after user program exit");
    let mut executor = Executor::new();
    executor.spawn(Task::new(keyboard::print_keypresses()));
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
