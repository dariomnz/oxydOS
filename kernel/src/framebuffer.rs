use bootloader_api::info::{FrameBuffer, FrameBufferInfo, PixelFormat};
use core::fmt;
use font8x8::UnicodeFonts;
use spin::Mutex;

/// Width of a single character cell in pixels.
pub const CHAR_WIDTH: usize = 8;
/// Height of a single character cell in pixels.
pub const CHAR_HEIGHT: usize = 8;

const LINE_SPACING: usize = 2;
/// Vertical distance between the start of two consecutive text lines.
const LINE_HEIGHT: usize = CHAR_HEIGHT + LINE_SPACING;
const BORDER_PADDING: usize = 1;

/// Global text writer backed by the bootloader's pixel framebuffer.
static WRITER: Mutex<Option<FrameBufferWriter>> = Mutex::new(None);

/// Initializes the global writer with the framebuffer passed by the bootloader.
///
/// This must be called exactly once, before the first `print!`/`println!`.
pub fn init(framebuffer: FrameBuffer) {
    let info = framebuffer.info();
    let buffer = framebuffer.into_buffer();
    *WRITER.lock() = Some(FrameBufferWriter::new(buffer, info));
}

/// Erases the framebuffer and resets the cursor.
pub fn clear() {
    if let Some(writer) = WRITER.lock().as_mut() {
        writer.clear();
    }
}

/// Returns the current cursor position in pixels.
pub fn cursor() -> (usize, usize) {
    match WRITER.lock().as_ref() {
        Some(writer) => (writer.x_pos, writer.y_pos),
        None => (0, 0),
    }
}

/// Reads a pixel as an RGB triple. Returns black if the writer is uninitialized.
pub fn pixel(x: usize, y: usize) -> (u8, u8, u8) {
    match WRITER.lock().as_ref() {
        Some(writer) => writer.pixel(x, y),
        None => (0, 0, 0),
    }
}

#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    use core::fmt::Write;
    use x86_64::instructions::interrupts;

    interrupts::without_interrupts(|| {
        let mut guard = WRITER.lock();
        if let Some(writer) = guard.as_mut() {
            writer.write_fmt(args).unwrap();
        } else {
            drop(guard);
            // Before the framebuffer is available (e.g. in an early panic),
            // fall back to the serial port.
            crate::serial::_print(args);
        }
    });
}

/// Write raw bytes to the screen without adding a newline. Used by syscall 1
/// so a program can print a prompt (`$ `) or echo a single keystroke.
pub fn print_bytes(bytes: &[u8]) {
    use x86_64::instructions::interrupts;

    interrupts::without_interrupts(|| {
        let mut guard = WRITER.lock();
        if let Some(writer) = guard.as_mut() {
            for &byte in bytes {
                // User programs emit ASCII; ignore the rest rather than
                // rendering a replacement glyph.
                if byte < 0x80 {
                    writer.write_char(byte as char);
                }
            }
        } else {
            drop(guard);
            crate::serial::print_bytes(bytes);
        }
    });
}

/// Prints to the framebuffer.
#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => ($crate::framebuffer::_print(format_args!($($arg)*)));
}

/// Prints to the framebuffer, appending a newline.
#[macro_export]
macro_rules! println {
    () => ($crate::print!("\n"));
    ($($arg:tt)*) => ($crate::print!("{}\n", format_args!($($arg)*)));
}

/// A text writer that renders an 8x8 bitmap font into a linear framebuffer.
pub struct FrameBufferWriter {
    framebuffer: &'static mut [u8],
    info: FrameBufferInfo,
    x_pos: usize,
    y_pos: usize,
}

impl FrameBufferWriter {
    /// Creates a new writer and clears the framebuffer.
    pub fn new(framebuffer: &'static mut [u8], info: FrameBufferInfo) -> Self {
        let mut writer = Self {
            framebuffer,
            info,
            x_pos: BORDER_PADDING,
            y_pos: BORDER_PADDING,
        };
        writer.clear();
        writer
    }

    /// Erases all text on the screen and resets the cursor.
    pub fn clear(&mut self) {
        self.framebuffer.fill(0);
        self.x_pos = BORDER_PADDING;
        self.y_pos = BORDER_PADDING;
    }

    fn newline(&mut self) {
        self.y_pos += LINE_HEIGHT;
        self.x_pos = BORDER_PADDING;
        self.scroll_if_needed();
    }

    /// Scrolls the rendered content up by one text line when the cursor has
    /// moved past the last visible line.
    fn scroll_if_needed(&mut self) {
        let last_line_y = self
            .info
            .height
            .saturating_sub(CHAR_HEIGHT + BORDER_PADDING);
        if self.y_pos <= last_line_y {
            return;
        }

        self.scroll_up();

        // A burst of blank lines can move the cursor several lines at once;
        // pin it to the bottom instead of writing off-screen.
        if self.y_pos > last_line_y {
            self.y_pos = last_line_y;
        }
    }

    /// Moves every rendered row up by one text line, discarding the top line
    /// and clearing the rows exposed at the bottom.
    fn scroll_up(&mut self) {
        let row_bytes = self.info.stride * self.info.bytes_per_pixel;
        let scroll_bytes = LINE_HEIGHT * row_bytes;
        let len = self.framebuffer.len();
        if scroll_bytes >= len {
            return;
        }

        // `copy_within` has memmove semantics, so the overlapping rows are safe.
        self.framebuffer.copy_within(scroll_bytes.., 0);
        self.framebuffer[len - scroll_bytes..].fill(0);

        self.y_pos = self.y_pos.saturating_sub(LINE_HEIGHT);
    }

    fn write_char(&mut self, c: char) {
        match c {
            '\n' => self.newline(),
            '\r' => self.x_pos = BORDER_PADDING,
            '\x08' => {
                // Backspace: step one cell back and erase the glyph there.
                if self.x_pos >= BORDER_PADDING + CHAR_WIDTH {
                    self.x_pos -= CHAR_WIDTH;
                    for row in 0..CHAR_HEIGHT {
                        for col in 0..CHAR_WIDTH {
                            self.write_pixel(self.x_pos + col, self.y_pos + row, 0);
                        }
                    }
                }
            }
            c => {
                if self.x_pos + CHAR_WIDTH + BORDER_PADDING > self.info.width {
                    self.newline();
                }
                self.scroll_if_needed();

                let glyph = get_glyph(c);
                for (row, bits) in glyph.iter().enumerate() {
                    for col in 0..CHAR_WIDTH {
                        let intensity = if *bits & (1 << col) != 0 { 0xff } else { 0 };
                        self.write_pixel(self.x_pos + col, self.y_pos + row, intensity);
                    }
                }
                self.x_pos += CHAR_WIDTH;
            }
        }
    }

    fn write_pixel(&mut self, x: usize, y: usize, intensity: u8) {
        if x >= self.info.width || y >= self.info.height {
            return;
        }

        let pixel_offset = y * self.info.stride + x;
        let byte_offset = pixel_offset * self.info.bytes_per_pixel;
        let bytes_per_pixel = self.info.bytes_per_pixel.min(4);

        let color = match self.info.pixel_format {
            PixelFormat::Rgb => [intensity, intensity, intensity, 0],
            PixelFormat::Bgr => [intensity, intensity, intensity, 0],
            PixelFormat::U8 => [intensity, 0, 0, 0],
            PixelFormat::Unknown { .. } => [intensity, intensity, intensity, 0],
            _ => [intensity, intensity, intensity, 0],
        };

        for i in 0..bytes_per_pixel {
            unsafe {
                core::ptr::write_volatile(&mut self.framebuffer[byte_offset + i], color[i]);
            }
        }
    }

    fn pixel(&self, x: usize, y: usize) -> (u8, u8, u8) {
        if x >= self.info.width || y >= self.info.height {
            return (0, 0, 0);
        }

        let pixel_offset = y * self.info.stride + x;
        let byte_offset = pixel_offset * self.info.bytes_per_pixel;
        let bytes = &self.framebuffer[byte_offset..byte_offset + self.info.bytes_per_pixel.min(4)];

        match self.info.pixel_format {
            PixelFormat::Rgb => (bytes[0], bytes[1], bytes[2]),
            PixelFormat::Bgr => (bytes[2], bytes[1], bytes[0]),
            PixelFormat::U8 => (bytes[0], 0, 0),
            PixelFormat::Unknown { .. } => (bytes[0], bytes[0], bytes[0]),
            _ => (bytes[0], bytes[0], bytes[0]),
        }
    }
}

impl fmt::Write for FrameBufferWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            self.write_char(c);
        }
        Ok(())
    }
}

fn get_glyph(c: char) -> [u8; 8] {
    font8x8::BASIC_FONTS
        .get(c)
        .or_else(|| font8x8::BASIC_FONTS.get('?'))
        .unwrap_or([0xff; 8])
}

#[test_case]
fn test_println_simple() {
    println!("test_println_simple output");
}

#[test_case]
fn test_println_many() {
    for _ in 0..100 {
        println!("test_println_many output");
    }
}

#[test_case]
fn test_println_output() {
    use x86_64::instructions::interrupts;

    let s = "Some test string";
    interrupts::without_interrupts(|| {
        clear();
        let (x, y) = cursor();
        _print(format_args!("{}", s));

        for (i, c) in s.chars().enumerate() {
            let glyph = get_glyph(c);
            for (row, bits) in glyph.iter().enumerate() {
                for col in 0..CHAR_WIDTH {
                    let expected = *bits & (1 << col) != 0;
                    let (r, g, b) = pixel(x + i * CHAR_WIDTH + col, y + row);
                    assert_eq!(expected, r != 0 || g != 0 || b != 0);
                }
            }
        }
    });
}

#[test_case]
fn test_scroll() {
    use x86_64::instructions::interrupts;

    interrupts::without_interrupts(|| {
        clear();
        let (x, y) = cursor();

        // Two distinct markers on the first two lines.
        _print(format_args!("A\nB"));

        // Each newline normally advances the cursor by a whole line. Once the
        // screen is full a newline scrolls instead, so the cursor stops moving.
        let mut prev_y = cursor().1;
        let mut scrolled = false;
        for _ in 0..256 {
            _print(format_args!("\n"));
            let current_y = cursor().1;
            if current_y <= prev_y {
                scrolled = true;
                break;
            }
            prev_y = current_y;
        }
        assert!(scrolled, "expected the screen to scroll");

        // The second line must now occupy the first line's spot, which proves
        // the content moved up one line rather than being cleared.
        for (row, bits) in get_glyph('B').iter().enumerate() {
            for col in 0..CHAR_WIDTH {
                let expected = *bits & (1 << col) != 0;
                let (r, g, b) = pixel(x + col, y + row);
                assert_eq!(expected, r != 0 || g != 0 || b != 0);
            }
        }
    });
}
