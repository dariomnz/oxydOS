# oxydOS

A small x86_64 operating system written in Rust, based on the
[Writing an OS in Rust](https://os.phil-opp.com/) series.

It uses [`bootloader`](https://crates.io/crates/bootloader) v0.11, which supports
both BIOS and UEFI disk images. This project currently boots the BIOS image,
because the interrupt handling still uses the legacy PIC.

## Requirements

- A nightly Rust toolchain (see `rust-toolchain.toml`)
- `qemu-system-x86_64`

The toolchain file installs the `x86_64-unknown-none` target and the
`llvm-tools` component automatically.

## Build and run

```sh
cargo run
```

This builds the kernel, creates `target/.../bios.img`, and boots it in QEMU.
Pass `--headless` to run without a graphical window:

```sh
cargo run -- --headless
```

## Tests

The test runner builds every test binary once and boots them all in parallel in
QEMU, then prints each binary's serial output:

```sh
cargo test-kernel
```

## Project layout

- `src/main.rs` – tiny launcher that forwards `cargo run` to the runner crate
- `runner/` – actual host-side runner (separate crate, excluded from the
  workspace) that creates the disk image and starts QEMU. Keeping it outside the
  workspace avoids making rust-analyzer run the expensive `bootloader` build
  script on every check.
- `kernel/` – the actual `no_std` kernel
  - `src/framebuffer.rs` – text output on the bootloader's pixel framebuffer
  - `tests/` – integration tests that are booted as kernels
