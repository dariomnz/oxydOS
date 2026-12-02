#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(oxyd_os::test_runner)]
#![reexport_test_harness_main = "test_main"]
use bootloader::{BootInfo, entry_point};
use core::panic::PanicInfo;
use oxyd_os::println;

entry_point!(kernel_main);

fn kernel_main(_boot_info: &'static BootInfo) -> ! {
    println!("Hello World{}", "!");

    oxyd_os::init();

    #[cfg(test)]
    test_main();

    println!("It did not crash!");
    oxyd_os::hlt_loop();
}

/// This function is called on panic.
#[cfg(not(test))]
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("{}", info);
    oxyd_os::hlt_loop();
}

#[cfg(test)]
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    oxyd_os::test_panic_handler(info)
}
