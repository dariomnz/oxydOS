use core::convert::TryInto;

const MAGIC: &[u8; 8] = b"OXYDFS01";
const ENTRY_SIZE: usize = 64;
const NAME_SIZE: usize = 32;
const FIRST_ENTRY: usize = 24;

/// A read-only view of a filesystem image stored in memory.
pub struct FileSystem {
    image: &'static [u8],
}

impl FileSystem {
    pub fn new(image: &'static [u8]) -> Result<Self, &'static str> {
        let magic = image.get(..8).ok_or("image too small")?;
        if &magic[..] != &MAGIC[..] {
            return Err("bad filesystem magic");
        }
        Ok(Self { image })
    }

    /// Where `_start` is inside the file we are going to load.
    pub fn entry_offset(&self) -> u64 {
        let bytes: [u8; 8] = self.image[16..24].try_into().unwrap();
        u64::from_le_bytes(bytes)
    }

    /// Look up a file by name and return its bytes.
    pub fn read_file(&self, name: &str) -> Option<&'static [u8]> {
        let image = self.image;

        let count_bytes = image.get(8..16)?;
        let count = u64::from_le_bytes(count_bytes.try_into().ok()?) as usize;

        for i in 0..count {
            let start = FIRST_ENTRY.checked_add(i.checked_mul(ENTRY_SIZE)?)?;
            let entry = image.get(start..start.checked_add(ENTRY_SIZE)?)?;

            // Name is zero-padded; find the first NUL.
            let raw_name = &entry[..NAME_SIZE];
            let name_len = raw_name
                .iter()
                .position(|&byte| byte == 0)
                .unwrap_or(NAME_SIZE);
            let stored = core::str::from_utf8(&raw_name[..name_len]).ok()?;
            if stored != name {
                continue;
            }

            let offset = u64::from_le_bytes(
                entry[NAME_SIZE..NAME_SIZE + 8].try_into().ok()?,
            ) as usize;
            let length = u64::from_le_bytes(
                entry[NAME_SIZE + 8..NAME_SIZE + 16].try_into().ok()?,
            ) as usize;

            return image.get(offset..offset.checked_add(length)?);
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATA_START: usize = 4096;

    // Const helpers so the test images need no heap (the kernel test harness
    // does not initialise an allocator).
    const fn put_bytes(image: &mut [u8], at: usize, bytes: &[u8]) {
        let mut i = 0;
        while i < bytes.len() {
            image[at + i] = bytes[i];
            i += 1;
        }
    }

    const fn put_u64(image: &mut [u8], at: usize, value: u64) {
        let mut i = 0;
        while i < 8 {
            image[at + i] = (value >> (8 * i)) as u8;
            i += 1;
        }
    }

    const fn put_entry(image: &mut [u8], index: usize, name: &[u8], offset: u64, length: u64) {
        let base = FIRST_ENTRY + index * ENTRY_SIZE;
        put_bytes(image, base, name);
        put_u64(image, base + NAME_SIZE, offset);
        put_u64(image, base + NAME_SIZE + 8, length);
    }

    const fn image_with_one_file<const N: usize>(entry: u64, name: &[u8], data: &[u8]) -> [u8; N] {
        let mut image = [0u8; N];
        put_bytes(&mut image, 0, MAGIC);
        image[8] = 1;
        put_u64(&mut image, 16, entry);
        put_entry(&mut image, 0, name, DATA_START as u64, data.len() as u64);
        put_bytes(&mut image, DATA_START, data);
        image
    }

    const fn image_with_two_files<const N: usize>(
        entry: u64,
        name1: &[u8],
        data1: &[u8],
        name2: &[u8],
        data2: &[u8],
        offset2: u64,
    ) -> [u8; N] {
        let mut image = [0u8; N];
        put_bytes(&mut image, 0, MAGIC);
        image[8] = 2;
        put_u64(&mut image, 16, entry);
        put_entry(&mut image, 0, name1, DATA_START as u64, data1.len() as u64);
        put_entry(&mut image, 1, name2, offset2, data2.len() as u64);
        put_bytes(&mut image, DATA_START, data1);
        put_bytes(&mut image, offset2 as usize, data2);
        image
    }

    const ONE_FILE: [u8; 4104] = image_with_one_file(0x1234, b"hello", b"world");
    const TWO_FILES: [u8; 4112] = image_with_two_files(
        0x5678,
        b"hello",
        b"world",
        b"other",
        b"second",
        4101,
    );
    const FULL_NAME: [u8; 4104] =
        image_with_one_file(0, b"01234567890123456789012345678901", b"x");
    const BAD_MAGIC: [u8; 4104] = {
        let mut image = ONE_FILE;
        image[0] = 0;
        image
    };
    const OUT_OF_BOUNDS: [u8; 4104] = {
        let mut image = ONE_FILE;
        put_u64(&mut image, FIRST_ENTRY + NAME_SIZE + 8, 4096);
        image
    };
    const EMPTY: [u8; 0] = [];

    const RAMDISK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ramdisk.img"));
    const PROGRAM: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/user.bin"));
    const ENTRY: u64 = u64::from_le_bytes(*include_bytes!(concat!(env!("OUT_DIR"), "/entry.bin")));

    #[test_case]
    fn rejects_an_image_that_is_too_small() {
        assert_eq!(FileSystem::new(&EMPTY).err(), Some("image too small"));
    }

    #[test_case]
    fn rejects_bad_magic() {
        assert_eq!(FileSystem::new(&BAD_MAGIC).err(), Some("bad filesystem magic"));
    }

    #[test_case]
    fn reads_a_file_by_name() {
        let fs = FileSystem::new(&ONE_FILE).unwrap();
        assert_eq!(fs.entry_offset(), 0x1234);
        assert_eq!(fs.read_file("hello"), Some(&b"world"[..]));
        assert_eq!(fs.read_file("hell"), None);
        assert_eq!(fs.read_file("hello!"), None);
    }

    #[test_case]
    fn walks_all_directory_entries() {
        let fs = FileSystem::new(&TWO_FILES).unwrap();
        assert_eq!(fs.entry_offset(), 0x5678);
        assert_eq!(fs.read_file("hello"), Some(&b"world"[..]));
        assert_eq!(fs.read_file("other"), Some(&b"second"[..]));
        assert_eq!(fs.read_file("missing"), None);
    }

    #[test_case]
    fn reads_a_name_that_fills_the_whole_field() {
        let fs = FileSystem::new(&FULL_NAME).unwrap();
        assert_eq!(
            fs.read_file("01234567890123456789012345678901"),
            Some(&b"x"[..])
        );
    }

    #[test_case]
    fn returns_none_for_a_file_outside_the_image() {
        let fs = FileSystem::new(&OUT_OF_BOUNDS).unwrap();
        assert_eq!(fs.read_file("hello"), None);
    }

    #[test_case]
    fn reads_the_generated_ramdisk() {
        let fs = FileSystem::new(RAMDISK).unwrap();
        assert_eq!(fs.entry_offset(), ENTRY);
        assert_eq!(fs.read_file("hello"), Some(PROGRAM));
    }
}
