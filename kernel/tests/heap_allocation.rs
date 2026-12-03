#![no_std]
#![no_main]
#![feature(custom_test_frameworks)]
#![test_runner(oxyd_os::test_runner)]
#![reexport_test_harness_main = "test_main"]

extern crate alloc;

use bootloader_api::config::{BootloaderConfig, Mapping};
use bootloader_api::{BootInfo, entry_point};
use core::panic::PanicInfo;

pub static BOOTLOADER_CONFIG: BootloaderConfig = {
    let mut config = BootloaderConfig::new_default();
    config.mappings.physical_memory = Some(Mapping::Dynamic);
    config
};

entry_point!(main, config = &BOOTLOADER_CONFIG);

fn main(boot_info: &'static mut BootInfo) -> ! {
    use oxyd_os::allocator;
    use oxyd_os::memory::{self, BootInfoFrameAllocator};
    use x86_64::VirtAddr;

    if let Some(framebuffer) = boot_info.framebuffer.take() {
        oxyd_os::framebuffer::init(framebuffer);
    }

    oxyd_os::init();
    let physical_memory_offset = boot_info
        .physical_memory_offset
        .into_option()
        .expect("the bootloader did not map the physical memory");
    let phys_mem_offset = VirtAddr::new(physical_memory_offset);
    let mut mapper = unsafe { memory::init(phys_mem_offset) };
    let mut frame_allocator = unsafe { BootInfoFrameAllocator::init(&boot_info.memory_regions) };
    allocator::init_heap(&mut mapper, &mut frame_allocator).expect("heap initialization failed");

    test_main();
    loop {}
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    oxyd_os::test_panic_handler(info)
}

use alloc::boxed::Box;

#[test_case]
fn simple_allocation() {
    let heap_value_1 = Box::new(41);
    let heap_value_2 = Box::new(13);
    assert_eq!(*heap_value_1, 41);
    assert_eq!(*heap_value_2, 13);
}

use alloc::vec::Vec;

#[test_case]
fn large_vec() {
    let n = 1000;
    let mut vec = Vec::new();
    for i in 0..n {
        vec.push(i);
    }
    assert_eq!(vec.iter().sum::<u64>(), (n - 1) * n / 2);
}

use oxyd_os::allocator::HEAP_SIZE;

#[test_case]
fn many_boxes() {
    for i in 0..HEAP_SIZE {
        let x = Box::new(i);
        assert_eq!(*x, i);
    }
}

#[test_case]
fn nested_vecs() {
    let mut outer = Vec::new();
    for i in 0..100 {
        let mut inner = Vec::new();
        for j in 0..10 {
            inner.push(i * 10 + j);
        }
        outer.push(inner);
    }
    assert_eq!(outer.len(), 100);
    assert_eq!(outer[42][7], 427);
}

#[test_case]
fn zero_sized_allocations() {
    let units: Vec<()> = (0..HEAP_SIZE).map(|_| ()).collect();
    assert_eq!(units.len(), HEAP_SIZE);
}

#[test_case]
fn alignment() {
    for _ in 0..100 {
        let value = Box::new(0x1234_5678_u128);
        let address = &*value as *const u128 as usize;
        assert_eq!(address % core::mem::align_of::<u128>(), 0);
    }
}
