//! Thin launcher so that `cargo run` at the workspace root keeps working the
//! same way as before. The real runner lives in the excluded `runner/` crate;
//! keeping it out of the workspace prevents rust-analyzer from executing the
//! expensive `bootloader` build script while editing the kernel.

use std::{
    env,
    path::PathBuf,
    process::{Command, exit},
};

fn main() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("runner")
        .join("Cargo.toml");
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());

    let status = Command::new(cargo)
        .arg("run")
        .arg("--manifest-path")
        .arg(manifest)
        .arg("--")
        .args(env::args_os().skip(1))
        .status()
        .expect("failed to start the runner");

    exit(status.code().unwrap_or(1));
}
