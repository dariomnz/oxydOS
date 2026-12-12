//! Programmable Interval Timer (PIT) and the kernel tick counter.
//!
//! The PIT is reprogrammed from its default ~18.2 Hz to 100 Hz, which gives the
//! `sleep` syscall a 10 ms resolution. The timer interrupt increments `TICKS`
//! and wakes any process that registered a sleeper waker.

use core::sync::atomic::{AtomicU64, Ordering};
use core::task::Waker;
use futures::task::AtomicWaker;
use x86_64::instructions::port::Port;

const PIT_FREQUENCY: u32 = 1_193_182;
/// How many timer interrupts happen per second.
pub const TICKS_PER_SECOND: u64 = 100;

static TICKS: AtomicU64 = AtomicU64::new(0);
/// The executor task that is currently sleeping, if any. All user programs run
/// inside the same executor task, so a single waker is enough.
static SLEEP_WAKER: AtomicWaker = AtomicWaker::new();

/// Program PIT channel 0 to `TICKS_PER_SECOND` and unmask its IRQ.
pub fn init() {
    // Make sure IRQ0 reaches the CPU even if the bootloader masked it.
    let mut pics = crate::interrupts::PICS.lock();
    unsafe {
        let [mask1, mask2] = pics.read_masks();
        pics.write_masks(mask1 & !1, mask2);
    }

    let divisor = (PIT_FREQUENCY / TICKS_PER_SECOND as u32) as u16;
    unsafe {
        // Channel 0, lobyte/hibyte, mode 3 (square wave), binary.
        Port::<u8>::new(0x43).write(0x36);
        let mut channel0 = Port::<u8>::new(0x40);
        channel0.write((divisor & 0xff) as u8);
        channel0.write((divisor >> 8) as u8);
    }
}

/// Number of timer ticks since boot.
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

/// Called from the timer interrupt handler.
pub fn tick() {
    TICKS.fetch_add(1, Ordering::Relaxed);
    // No-op until a sleeping process registers itself.
    SLEEP_WAKER.wake();
}

/// Ask the timer interrupt to wake `waker` on the next tick.
pub fn register_sleeper(waker: &Waker) {
    SLEEP_WAKER.register(waker);
}

/// Convert milliseconds to timer ticks, rounding up.
pub fn ms_to_ticks(ms: u64) -> u64 {
    let scaled = ms.saturating_mul(TICKS_PER_SECOND);
    scaled.saturating_add(999) / 1000
}

#[test_case]
fn timer_advances() {
    let start = ticks();
    let deadline = start + ms_to_ticks(50).max(1);
    while ticks() < deadline {
        x86_64::instructions::hlt();
    }
}
