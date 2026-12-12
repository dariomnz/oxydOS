use std::{env, fs, path::PathBuf};

/// Everything Cargo exposes about the user binaries we put on the ramdisk.
/// The environment variable name is
/// `CARGO_BIN_FILE_<dependency>_<binary>` for artifact dependencies.
const PROGRAMS: [(&str, &str); 4] = [
    ("hello", "CARGO_BIN_FILE_USER_PROGRAM_hello"),
    ("shell", "CARGO_BIN_FILE_USER_PROGRAM_shell"),
    ("cat", "CARGO_BIN_FILE_USER_PROGRAM_cat"),
    ("ls", "CARGO_BIN_FILE_USER_PROGRAM_ls"),
];

fn main() {
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let user_dir = manifest_dir
        .parent()
        .expect("kernel has no parent dir")
        .join("user");
    let common_dir = manifest_dir
        .parent()
        .expect("kernel has no parent dir")
        .join("common");

    // Absolute paths keep rust-analyzer from considering the build script
    // permanently dirty (a relative path is ambiguous between the package root
    // and the workspace root).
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
        common_dir.join("Cargo.toml").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        common_dir.join("src/lib.rs").display()
    );
    for source in [
        "src/lib.rs",
        "src/bin/hello.rs",
        "src/bin/shell.rs",
        "src/bin/cat.rs",
        "src/bin/ls.rs",
    ] {
        println!(
            "cargo:rerun-if-changed={}",
            user_dir.join(source).display()
        );
    }

    // Parse every user binary into a flat image and remember where `_start` is.
    let mut files: Vec<(&str, Vec<u8>, u64)> = Vec::new();
    for (name, key) in PROGRAMS {
        let path = env::var_os(key)
            .unwrap_or_else(|| panic!("artifact dependency for {name} is missing ({key})"));
        let elf = fs::read(&path).unwrap_or_else(|e| panic!("failed to read {name}: {e}"));
        let (entry, flat) = parse_elf(&elf);

        // The unit tests still compare against a known hello image/entry.
        if name == "hello" {
            fs::write(out_dir.join("entry.bin"), entry.to_le_bytes()).unwrap();
            fs::write(out_dir.join("user.bin"), &flat).unwrap();
        }
        files.push((name, flat, entry));
    }

    // A plain text file for `cat` to read.
    files.push(("greeting.txt", b"Hello from the ramdisk!\n".to_vec(), 0));

    let image = make_ramdisk(&files);
    fs::write(out_dir.join("ramdisk.img"), &image).unwrap();
}

/// Pack named files into a small read-only OXYDFS01 image.
///
/// Superblock (24 bytes): magic, entry count, 8 reserved bytes.
/// Each 64-byte entry: name[32], data offset, data length, entry offset, unused.
fn make_ramdisk(files: &[(&str, Vec<u8>, u64)]) -> Vec<u8> {
    const MAGIC: &[u8; 8] = b"OXYDFS01";
    const NAME_SIZE: usize = 32;
    const ENTRY_SIZE: usize = 64;
    const FIRST_ENTRY: usize = 24;
    const DATA_START: usize = 4096;

    // Give every file its own page-aligned region in the data area.
    let mut data: Vec<u8> = Vec::new();
    let mut offsets = Vec::with_capacity(files.len());
    for (_, bytes, _) in files {
        offsets.push(DATA_START + data.len());
        data.extend_from_slice(bytes);
        while data.len() % 4096 != 0 {
            data.push(0);
        }
    }

    let mut image = vec![0u8; DATA_START + data.len()];
    image[..8].copy_from_slice(MAGIC);
    image[8..16].copy_from_slice(&(files.len() as u64).to_le_bytes());

    for (i, ((name, bytes, entry), offset)) in files.iter().zip(offsets).enumerate() {
        let base = FIRST_ENTRY + i * ENTRY_SIZE;
        let name = name.as_bytes();
        assert!(name.len() <= NAME_SIZE, "file name too long");
        image[base..base + name.len()].copy_from_slice(name);
        image[base + NAME_SIZE..base + NAME_SIZE + 8]
            .copy_from_slice(&(offset as u64).to_le_bytes());
        image[base + NAME_SIZE + 8..base + NAME_SIZE + 16]
            .copy_from_slice(&(bytes.len() as u64).to_le_bytes());
        image[base + NAME_SIZE + 16..base + NAME_SIZE + 24]
            .copy_from_slice(&entry.to_le_bytes());
    }

    image[DATA_START..DATA_START + data.len()].copy_from_slice(&data);
    image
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

/// Where the kernel maps flat binaries. Needed to resolve PIE relocations.
const LOAD_BASE: u64 = 0x400000;

/// Turn our ELF into a flat binary: byte offset == virtual address minus the
/// lowest load address. PIE GOT entries are patched here too, since user space
/// has no dynamic linker to apply them at load time.
fn parse_elf(elf: &[u8]) -> (u64, Vec<u8>) {
    assert_eq!(&elf[..4], b"\x7fELF", "not an ELF file");
    assert_eq!(elf[4], 2, "not ELF64");
    assert_eq!(elf[5], 1, "not little endian");

    let entry = u64le(&elf[24..32]); // e_entry
    let phoff = u64le(&elf[32..40]) as usize;
    let phentsize = u16le(&elf[54..56]) as usize;
    let phnum = u16le(&elf[56..58]) as usize;

    let mut segments = Vec::new();
    let mut base = u64::MAX;
    for index in 0..phnum {
        let start = phoff + index * phentsize;
        let header = &elf[start..start + phentsize];
        if u32le(&header[..4]) != 1 {
            continue; // not PT_LOAD
        }
        let file_offset = u64le(&header[8..16]) as usize; // p_offset
        let vaddr = u64le(&header[16..24]); // p_vaddr
        let file_size = u64le(&header[32..40]) as usize; // p_filesz
        base = base.min(vaddr);
        segments.push((file_offset, vaddr, file_size));
    }
    assert!(!segments.is_empty(), "ELF has no loadable segments");

    let mut flat = Vec::new();
    for (file_offset, vaddr, file_size) in segments {
        let offset = (vaddr - base) as usize;
        if flat.len() < offset + file_size {
            flat.resize(offset + file_size, 0);
        }
        flat[offset..offset + file_size]
            .copy_from_slice(&elf[file_offset..file_offset + file_size]);
    }

    apply_relative_relocations(elf, &mut flat, base, LOAD_BASE);
    (entry - base, flat)
}

/// Apply `R_X86_64_RELATIVE` entries from `.rela.dyn` to the flat image. For a
/// PIE at load address `load_base`, each GOT slot becomes `load_base + addend`.
fn apply_relative_relocations(elf: &[u8], flat: &mut [u8], base: u64, load_base: u64) {
    const PT_DYNAMIC: u32 = 2;
    const DT_RELA: u64 = 7;
    const DT_RELASZ: u64 = 8;
    const R_X86_64_RELATIVE: u64 = 8;

    let phoff = u64le(&elf[32..40]) as usize;
    let phentsize = u16le(&elf[54..56]) as usize;
    let phnum = u16le(&elf[56..58]) as usize;

    let mut rela = None;
    let mut rela_size = 0usize;
    for index in 0..phnum {
        let header = &elf[phoff + index * phentsize..phoff + (index + 1) * phentsize];
        if u32le(&header[..4]) != PT_DYNAMIC {
            continue;
        }
        let offset = u64le(&header[8..16]) as usize;
        let size = u64le(&header[32..40]) as usize;
        let mut pos = offset;
        while pos + 16 <= offset + size {
            match u64le(&elf[pos..pos + 8]) {
                DT_RELA => rela = Some(u64le(&elf[pos + 8..pos + 16]) as usize),
                DT_RELASZ => rela_size = u64le(&elf[pos + 8..pos + 16]) as usize,
                0 => break,
                _ => {}
            }
            pos += 16;
        }
    }

    let Some(start) = rela else {
        return;
    };
    let mut pos = start;
    while pos + 24 <= start + rela_size {
        let r_offset = u64le(&elf[pos..pos + 8]);
        let r_info = u64le(&elf[pos + 8..pos + 16]);
        let r_addend = i64::from_le_bytes(elf[pos + 16..pos + 24].try_into().unwrap());
        if r_info & 0xffff_ffff == R_X86_64_RELATIVE {
            let target = (r_offset - base) as usize;
            let value = (load_base as i64 + r_addend) as u64;
            flat[target..target + 8].copy_from_slice(&value.to_le_bytes());
        }
        pos += 24;
    }
}
