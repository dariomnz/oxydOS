use core::convert::TryInto;

const MAGIC: &[u8; 8] = b"OXYDFS01";
const ENTRY_SIZE: usize = 64;
const NAME_SIZE: usize = 32;
const FIRST_ENTRY: usize = 24;

/// A file on the ramdisk. `entry_offset` is where `_start` lives inside the
/// flat binary; plain text files leave it at zero.
#[derive(Clone, Copy)]
pub struct File<'a> {
    pub data: &'a [u8],
    pub entry_offset: u64,
}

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

    /// Iterate over the raw 64-byte directory entries.
    fn entries(&self) -> impl Iterator<Item = &'static [u8]> + '_ {
        let image = self.image;
        let count: usize = image
            .get(8..16)
            .and_then(|bytes| u64::from_le_bytes(bytes.try_into().ok()?).try_into().ok())
            .unwrap_or(0);

        (0..count).filter_map(move |i| {
            let start = FIRST_ENTRY.checked_add(i.checked_mul(ENTRY_SIZE)?)?;
            image.get(start..start.checked_add(ENTRY_SIZE)?)
        })
    }

    /// Look up a file by name and return its bytes plus its entry offset.
    pub fn read_file(&self, name: &str) -> Option<File<'static>> {
        for entry in self.entries() {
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

            let offset = u64::from_le_bytes(entry[32..40].try_into().ok()?) as usize;
            let length = u64::from_le_bytes(entry[40..48].try_into().ok()?) as usize;
            let entry_offset = u64::from_le_bytes(entry[48..56].try_into().ok()?);

            return Some(File {
                data: self.image.get(offset..offset.checked_add(length)?)?,
                entry_offset,
            });
        }
        None
    }

    /// Write all file names into `buf`, separated by NUL bytes.
    /// Returns the number of bytes written. Truncates cleanly if `buf` is small.
    pub fn list(&self, buf: &mut [u8]) -> usize {
        let mut written = 0;
        for entry in self.entries() {
            let raw_name = &entry[..NAME_SIZE];
            let name_len = raw_name
                .iter()
                .position(|&byte| byte == 0)
                .unwrap_or(NAME_SIZE);
            if written + name_len + 1 > buf.len() {
                break;
            }
            buf[written..written + name_len].copy_from_slice(&raw_name[..name_len]);
            written += name_len;
            buf[written] = 0;
            written += 1;
        }
        written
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

    const fn put_entry(
        image: &mut [u8],
        index: usize,
        name: &[u8],
        offset: u64,
        length: u64,
        entry: u64,
    ) {
        let base = FIRST_ENTRY + index * ENTRY_SIZE;
        put_bytes(image, base, name);
        put_u64(image, base + NAME_SIZE, offset);
        put_u64(image, base + NAME_SIZE + 8, length);
        put_u64(image, base + NAME_SIZE + 16, entry);
    }

    const fn image_with_one_file<const N: usize>(entry: u64, name: &[u8], data: &[u8]) -> [u8; N] {
        let mut image = [0u8; N];
        put_bytes(&mut image, 0, MAGIC);
        image[8] = 1;
        put_entry(&mut image, 0, name, DATA_START as u64, data.len() as u64, entry);
        put_bytes(&mut image, DATA_START, data);
        image
    }

    const fn image_with_two_files<const N: usize>(
        entry1: u64,
        name1: &[u8],
        data1: &[u8],
        entry2: u64,
        name2: &[u8],
        data2: &[u8],
        offset2: u64,
    ) -> [u8; N] {
        let mut image = [0u8; N];
        put_bytes(&mut image, 0, MAGIC);
        image[8] = 2;
        put_entry(
            &mut image,
            0,
            name1,
            DATA_START as u64,
            data1.len() as u64,
            entry1,
        );
        put_entry(&mut image, 1, name2, offset2, data2.len() as u64, entry2);
        put_bytes(&mut image, DATA_START, data1);
        put_bytes(&mut image, offset2 as usize, data2);
        image
    }

    const ONE_FILE: [u8; 4104] = image_with_one_file(0x1234, b"hello", b"world");
    const TWO_FILES: [u8; 4112] = image_with_two_files(
        0x5678,
        b"hello",
        b"world",
        0x9abc,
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
        let file = fs.read_file("hello").unwrap();
        assert_eq!(file.data, &b"world"[..]);
        assert_eq!(file.entry_offset, 0x1234);
        assert!(fs.read_file("hell").is_none());
        assert!(fs.read_file("hello!").is_none());
    }

    #[test_case]
    fn walks_all_directory_entries() {
        let fs = FileSystem::new(&TWO_FILES).unwrap();
        let first = fs.read_file("hello").unwrap();
        assert_eq!(first.data, &b"world"[..]);
        assert_eq!(first.entry_offset, 0x5678);
        let second = fs.read_file("other").unwrap();
        assert_eq!(second.data, &b"second"[..]);
        assert_eq!(second.entry_offset, 0x9abc);
        assert!(fs.read_file("missing").is_none());
    }

    #[test_case]
    fn lists_all_file_names() {
        let fs = FileSystem::new(&TWO_FILES).unwrap();
        let mut buf = [0u8; 64];
        let n = fs.list(&mut buf);
        assert_eq!(&buf[..n], b"hello\0other\0");
    }

    #[test_case]
    fn list_truncates_cleanly() {
        let fs = FileSystem::new(&TWO_FILES).unwrap();
        let mut buf = [0u8; 6];
        let n = fs.list(&mut buf);
        assert_eq!(&buf[..n], b"hello\0");
    }

    #[test_case]
    fn reads_a_name_that_fills_the_whole_field() {
        let fs = FileSystem::new(&FULL_NAME).unwrap();
        assert_eq!(
            fs.read_file("01234567890123456789012345678901").unwrap().data,
            &b"x"[..]
        );
    }

    #[test_case]
    fn returns_none_for_a_file_outside_the_image() {
        let fs = FileSystem::new(&OUT_OF_BOUNDS).unwrap();
        assert!(fs.read_file("hello").is_none());
    }

    #[test_case]
    fn reads_the_generated_ramdisk() {
        let fs = FileSystem::new(RAMDISK).unwrap();
        let hello = fs.read_file("hello").unwrap();
        assert_eq!(hello.data, PROGRAM);
        assert_eq!(hello.entry_offset, ENTRY);
        for name in ["shell", "cat", "ls", "greeting.txt"] {
            assert!(fs.read_file(name).is_some(), "missing {name}");
        }
        let mut buf = [0u8; 256];
        let n = fs.list(&mut buf);
        assert_eq!(
            &buf[..n],
            b"hello\0shell\0cat\0ls\0greeting.txt\0"
        );
    }
}
