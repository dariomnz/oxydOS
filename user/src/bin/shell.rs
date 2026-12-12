#![no_std]
#![no_main]

use user_program::{ERROR, exec, exit, print, println, read, wait};

const MAX_LINE: usize = 128;
const MAX_ARGS: usize = 8;

/// Read one line from fd 0 (the keyboard) into `line`, echoing as we go.
/// Backspace (`0x08`) removes the last character from both the line and the
/// screen.
fn read_line(line: &mut [u8; MAX_LINE + 1]) -> usize {
    let mut len = 0;
    loop {
        let mut byte = [0u8; 1];
        if read(0, &mut byte) == 0 {
            continue; // nothing typed yet; yield to the executor and retry
        }
        match byte[0] {
            b'\n' | b'\r' => {
                println!();
                return len;
            }
            0x08 => {
                if len != 0 {
                    len -= 1;
                    print!("\x08 \x08");
                }
            }
            b if len < MAX_LINE && b >= 0x20 && b < 0x7f => {
                line[len] = b;
                len += 1;
                print!("{}", b as char);
            }
            _ => {}
        }
    }
}

/// Replace spaces with NULs and build a borrowed slice per token.
fn tokenize<'a>(line: &'a mut [u8; MAX_LINE + 1], len: usize) -> (usize, [&'a str; MAX_ARGS]) {
    // First pass: terminate each token with NUL and remember its span.
    let mut spans = [(0usize, 0usize); MAX_ARGS];
    let mut argc = 0;
    let mut i = 0;
    while i < len && argc < MAX_ARGS {
        while i < len && line[i] == b' ' {
            i += 1;
        }
        if i >= len {
            break;
        }
        let start = i;
        while i < len && line[i] != b' ' {
            i += 1;
        }
        // `i == len` is still writable: the buffer has MAX_LINE + 1 bytes.
        line[i] = 0;
        spans[argc] = (start, i);
        argc += 1;
        // Step over the NUL we just wrote; otherwise it becomes the next token.
        i += 1;
    }

    // Second pass: hand out the borrowed slices.
    let frozen_line: &'a [u8] = &*line;
    let mut argv: [&'a str; MAX_ARGS] = [""; MAX_ARGS];
    for (slot, &(start, end)) in argv.iter_mut().zip(spans.iter()).take(argc) {
        *slot = core::str::from_utf8(&frozen_line[start..end]).unwrap_or("");
    }
    (argc, argv)
}

#[unsafe(no_mangle)]
pub extern "C" fn _start(_argc: usize, _argv: *const *const u8) -> ! {
    let mut line = [0u8; MAX_LINE + 1];
    loop {
        print!("$ ");
        let len = read_line(&mut line);
        if len == 0 {
            continue;
        }

        let (argc, argv) = tokenize(&mut line, len);
        match argv[0] {
            "exit" => exit(0),
            "echo" => {
                for arg in &argv[1..argc] {
                    print!("\"{}\" ", arg);
                }
                println!();
            }
            name => {
                let id = exec(name, &argv[..argc]);
                if id == ERROR {
                    println!("command not found");
                } else {
                    let code = wait(id);
                    if code != 0 {
                        println!("exit status: {}", code);
                    }
                }
            }
        }
    }
}
