use std::{env, fs, path::PathBuf};

fn main() {
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let user_dir = manifest_dir
        .parent()
        .expect("kernel has no parent dir")
        .join("user");

    // Use absolute paths here. A relative `../user/src/main.rs` is resolved
    // against the package root by Cargo, but rust-analyzer may resolve it
    // against the workspace root, which makes it think the script is always
    // dirty and re-run the build (and therefore the diagnostics check) forever.
    println!(
        "cargo:rerun-if-changed={}",
        manifest_dir.join("build.rs").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        user_dir.join("Cargo.toml").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        user_dir.join("src").join("main.rs").display()
    );

    // Cargo sets CARGO_BIN_FILE_<DEP>_<BIN> for artifact dependencies.
    let user = std::env::vars_os()
        .find(|(key, _)| {
            key.to_string_lossy()
                .starts_with("CARGO_BIN_FILE_USER_PROGRAM_")
        })
        .map(|(_, value)| PathBuf::from(value))
        .expect("user_program artifact dependency is missing");

    let elf = fs::read(&user).expect("failed to read user program ELF");
    let (entry, flat) = parse_elf(&elf);

    fs::write(out_dir.join("entry.bin"), entry.to_le_bytes()).unwrap();
    fs::write(out_dir.join("user.bin"), &flat).unwrap();
}

fn u16le(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn u32le(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn u64le(bytes: &[u8]) -> u64 {
    let mut array = [0u8; 8];
    array.copy_from_slice(&bytes[..8]);
    u64::from_le_bytes(array)
}

/// Turn our ELF into a flat binary: byte offset == virtual address.
fn parse_elf(elf: &[u8]) -> (u64, Vec<u8>) {
    assert_eq!(&elf[..4], b"\x7fELF", "not an ELF file");
    assert_eq!(elf[4], 2, "not ELF64");
    assert_eq!(elf[5], 1, "not little endian");

    let entry = u64le(&elf[24..32]); // e_entry
    let phoff = u64le(&elf[32..40]) as usize;
    let phentsize = u16le(&elf[54..56]) as usize;
    let phnum = u16le(&elf[56..58]) as usize;

    let mut flat = Vec::new();
    for index in 0..phnum {
        let start = phoff + index * phentsize;
        let header = &elf[start..start + phentsize];
        if u32le(&header[..4]) != 1 {
            continue; // not PT_LOAD
        }

        let offset = u64le(&header[8..16]) as usize; // p_offset
        let vaddr = u64le(&header[16..24]) as usize; // p_vaddr
        let filesz = u64le(&header[32..40]) as usize; // p_filesz

        if flat.len() < vaddr + filesz {
            flat.resize(vaddr + filesz, 0);
        }
        flat[vaddr..vaddr + filesz].copy_from_slice(&elf[offset..offset + filesz]);
    }

    assert!(!flat.is_empty(), "ELF has no loadable segments");
    (entry, flat)
}
