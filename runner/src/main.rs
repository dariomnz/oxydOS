use bootloader::BiosBoot;
use serde_json::Value;
use std::{
    env, fs,
    fs::OpenOptions,
    io,
    path::{Path, PathBuf},
    process::{exit, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// Exit codes of QEMU's `isa-debug-exit` device for `QemuExitCode::{Success, Failed}`.
const QEMU_SUCCESS: i32 = 33;
const QEMU_FAILED: i32 = 35;
const TEST_TIMEOUT: Duration = Duration::from_secs(60);

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();

    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print_help();
        return;
    }

    // Cargo invokes this binary as the test runner for bare-metal targets:
    //   cargo run -- --test <kernel-binary> <test-args...>
    if let Some(position) = args.iter().position(|arg| arg == "--test") {
        let kernel = args
            .get(position + 1)
            .expect("the test runner needs the path to a kernel binary");
        run_test_kernel(Path::new(kernel));
    }

    // `cargo test-kernel` uses this mode instead: it builds every test binary
    // once and boots them all in parallel instead of one QEMU at a time.
    if args.iter().any(|arg| arg == "--test-all") {
        run_all_tests();
        return;
    }

    if args.iter().any(|arg| arg == "uefi") {
        eprintln!(
            "UEFI booting is not supported yet: the kernel still uses the legacy PIC for \
             interrupts. Use the default BIOS image instead."
        );
        exit(1);
    }

    run_image(
        Path::new(env!("BIOS_PATH")),
        !args.iter().any(|arg| arg == "--headless"),
    );
}

fn print_help() {
    println!("Usage: cargo run [-- [bios|--headless|--test-all]]");
    println!();
    println!("  (no arguments)  boot the BIOS disk image in QEMU");
    println!("  --headless      boot without a QEMU window (serial output only)");
    println!("  --test-all      boot all test binaries in parallel (used by cargo test-kernel)");
    println!();
    println!(
        "The single-binary test runner is started by Cargo through the target runner setting."
    );
}

/// Configure QEMU for the fastest available boot. With KVM the bootloader boots
/// almost instantly; without it the q35 machine is significantly faster under
/// TCG than the default i440fx machine (about one second per test binary).
///
/// `serial` is either `stdio` or `file:<path>`. Test runs use a file so that
/// QEMU never sees the terminal as stdin and cannot leave it in raw mode.
fn qemu_command(image: &Path, serial: &str) -> Command {
    let mut command = Command::new("qemu-system-x86_64");
    command
        .arg("-drive")
        .arg(format!("format=raw,file={}", image.display()))
        .args([
            "-device",
            "isa-debug-exit,iobase=0xf4,iosize=0x04",
            "-serial",
            serial,
            "-display",
            "none",
            "--no-reboot",
        ]);

    if kvm_available() {
        command.args(["-accel", "kvm"]);
    } else {
        command.args(["-machine", "q35"]);
    }

    command
}

fn kvm_available() -> bool {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/kvm")
        .is_ok()
}

fn check_test_status(name: &str, code: Option<i32>) -> bool {
    match code {
        Some(QEMU_SUCCESS) => {
            println!("{name}: ok");
            true
        }
        Some(QEMU_FAILED) => {
            println!("{name}: FAILED");
            false
        }
        other => {
            println!("{name}: exited unexpectedly with code {other:?}");
            false
        }
    }
}

fn run_test_kernel(kernel: &Path) -> ! {
    let image = kernel.with_extension("mbr");
    BiosBoot::new(kernel)
        .create_disk_image(&image)
        .expect("failed to create the test disk image");

    // Keep stdin away from QEMU's stdio serial device so it cannot switch the
    // user's terminal into raw mode while the test runs.
    let status = qemu_command(&image, "stdio")
        .stdin(Stdio::null())
        .status()
        .expect("failed to start qemu-system-x86_64");

    let name = kernel.file_stem().unwrap_or_default().to_string_lossy();
    if check_test_status(&name, status.code()) {
        exit(0)
    } else {
        exit(1)
    }
}

/// Ask Cargo for the paths of all test binaries, without running them.
fn discover_test_binaries() -> Vec<(String, PathBuf)> {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let output = Command::new(cargo)
        .args([
            "test",
            "--package",
            "kernel",
            "--target",
            "x86_64-unknown-none",
            "--no-run",
            "--message-format=json",
        ])
        .stdout(Stdio::piped())
        .output()
        .expect("failed to ask Cargo for the test binaries");

    if !output.status.success() {
        eprintln!("{}", String::from_utf8_lossy(&output.stderr));
        exit(1);
    }

    let mut binaries = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Ok(artifact) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if artifact["reason"] != "compiler-artifact"
            || artifact["profile"]["test"].as_bool() != Some(true)
        {
            continue;
        }
        let Some(executable) = artifact["executable"].as_str() else {
            continue;
        };
        let name = artifact["target"]["name"]
            .as_str()
            .unwrap_or("test")
            .to_string();
        binaries.push((name, PathBuf::from(executable)));
    }
    binaries
}

/// Build a disk image and boot one test binary, keeping its serial output in a
/// file so that the results can be printed in a deterministic order later.
fn spawn_test(
    name: &str,
    binary: &Path,
    output_dir: &Path,
) -> thread::JoinHandle<(String, Option<i32>)> {
    let image = binary.with_extension("mbr");
    BiosBoot::new(binary)
        .create_disk_image(&image)
        .expect("failed to create the test disk image");

    let log_path = output_dir.join(format!("{name}.log"));
    let stderr_path = output_dir.join(format!("{name}.stderr"));
    // QEMU writes the serial output directly to the log file. Using `stdio`
    // here would make every QEMU instance reconfigure the user's terminal.
    let serial = format!("file:{}", log_path.display());
    let stderr_log = fs::File::create(&stderr_path).expect("failed to create the test stderr file");

    let name = name.to_string();
    thread::spawn(move || {
        let mut child = qemu_command(&image, &serial)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr_log))
            .spawn()
            .expect("failed to start qemu-system-x86_64");
        let deadline = Instant::now() + TEST_TIMEOUT;
        let code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
                Ok(None) => {
                    eprintln!("{name}: timed out after {:?}", TEST_TIMEOUT);
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                Err(error) => {
                    eprintln!("{name}: failed to wait for QEMU: {error}");
                    break None;
                }
            }
        };
        (name, code)
    })
}

fn run_all_tests() {
    let binaries = discover_test_binaries();
    if binaries.is_empty() {
        eprintln!("no test binaries found");
        exit(1);
    }

    let output_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("target")
        .join("test-output");
    fs::create_dir_all(&output_dir).expect("failed to create the test output directory");

    // Booting is the slow part, so start every QEMU instance before waiting for
    // any of them. The boot time is then the time of the slowest binary, not the
    // sum of all binaries.
    let mut running = Vec::new();
    for (name, binary) in &binaries {
        running.push(spawn_test(name, binary, &output_dir));
    }

    let mut failed = false;
    for handle in running {
        let (name, code) = handle.join().expect("test thread panicked");
        let log_path = output_dir.join(format!("{name}.log"));
        match fs::File::open(&log_path) {
            Ok(mut log) => {
                println!("--- {name} ---");
                let _ = io::copy(&mut log, &mut io::stdout());
            }
            Err(error) => eprintln!("failed to read {}: {error}", log_path.display()),
        }
        if !check_test_status(&name, code) {
            let stderr_path = output_dir.join(format!("{name}.stderr"));
            if let Ok(stderr) = fs::read_to_string(&stderr_path) {
                if !stderr.is_empty() {
                    eprintln!("--- {name} stderr ---\n{stderr}");
                }
            }
            failed = true;
        }
    }

    if failed {
        exit(1);
    }
}

fn run_image(image: &Path, display: bool) {
    let mut command = Command::new("qemu-system-x86_64");
    command
        .arg("-drive")
        .arg(format!("format=raw,file={}", image.display()))
        .args([
            "-device",
            "isa-debug-exit,iobase=0xf4,iosize=0x04",
            "-serial",
            "stdio",
        ]);

    if !display {
        command.args(["-display", "none"]);
    }

    let status = command
        .status()
        .expect("failed to start qemu-system-x86_64");
    // the guest uses isa-debug-exit, whose success code is not a shell "0"
    if status.code() == Some(QEMU_SUCCESS) {
        return;
    }
    if !status.success() {
        exit(status.code().unwrap_or(1));
    }
}
