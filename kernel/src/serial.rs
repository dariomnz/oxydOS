use spin::{LazyLock, Mutex};
use uart_16550::{Config, Uart16550Tty, backend::PioBackend};

pub static SERIAL1: LazyLock<Mutex<Uart16550Tty<PioBackend>>> = LazyLock::new(|| {
    Mutex::new(unsafe {
        Uart16550Tty::new_port(0x3F8, Config::default()).expect("failed to initialize UART")
    })
});

/// Write bytes to the serial port without appending a newline. The UART
/// handles `\n` and backspace the way a terminal expects.
pub fn print_bytes(bytes: &[u8]) {
    let text = core::str::from_utf8(bytes).unwrap_or("");
    _print(format_args!("{}", text));
}

#[doc(hidden)]
pub fn _print(args: ::core::fmt::Arguments) {
    use core::fmt::Write;
    use x86_64::instructions::interrupts;

    interrupts::without_interrupts(|| {
        SERIAL1
            .lock()
            .write_fmt(args)
            .expect("Printing to serial failed");
    });
}

/// Prints to the host through the serial interface.
#[macro_export]
macro_rules! serial_print {
    ($($arg:tt)*) => {
        $crate::serial::_print(format_args!($($arg)*));
    };
}

/// Prints to the host through the serial interface, appending a newline.
#[macro_export]
macro_rules! serial_println {
    () => ($crate::serial_print!("\n"));
    ($fmt:expr) => ($crate::serial_print!(concat!($fmt, "\n")));
    ($fmt:expr, $($arg:tt)*) => ($crate::serial_print!(
        concat!($fmt, "\n"), $($arg)*));
}
