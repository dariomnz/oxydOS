use std::path::PathBuf;

fn main() {
    // `OUT_DIR` is where build scripts should place generated files.
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());

    // Cargo sets `CARGO_BIN_FILE_<package>_<binary>` for artifact dependencies.
    // Looking it up by prefix keeps this build script independent of the exact
    // package and binary names.
    let kernel = std::env::vars_os()
        .find(|(key, _)| key.to_string_lossy().starts_with("CARGO_BIN_FILE_"))
        .map(|(_, value)| PathBuf::from(value))
        .expect("kernel artifact dependency is missing");

    let bios_path = out_dir.join("bios.img");
    bootloader::BiosBoot::new(&kernel)
        .create_disk_image(&bios_path)
        .expect("failed to create the BIOS disk image");

    // Make the image path available to the runner binary through `env!`.
    println!("cargo:rustc-env=BIOS_PATH={}", bios_path.display());
}
