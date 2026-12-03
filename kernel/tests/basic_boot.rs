#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(oxyd_os::test_runner)]
#![reexport_test_harness_main = "test_main"]

use bootloader_api::{BootInfo, entry_point};
use core::panic::PanicInfo;
use oxyd_os::println;

entry_point!(test_kernel_main);

fn test_kernel_main(boot_info: &'static mut BootInfo) -> ! {
    if let Some(framebuffer) = boot_info.framebuffer.take() {
        oxyd_os::framebuffer::init(framebuffer);
    }

    test_main();

    loop {}
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    oxyd_os::test_panic_handler(info)
}

#[test_case]
fn test_println() {
    println!("test_println output");
}
