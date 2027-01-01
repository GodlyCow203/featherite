//! Reads `lib/modules`, the file that holds every class of a JDK. It is
//! memory-mapped, so only the parts that are used get loaded.

use std::{fs::File, io, ops::Range, path::Path};

use memmap2::Mmap;

const MAGIC: u32 = 0xCAFE_DADA;
const HEADER: usize = 28;

pub struct JImage {
    map: Mmap,
}

#[derive(Default)]
struct Location {
    module: usize,
    parent: usize,
    base: usize,
    extension: usize,
    offset: usize,
    compressed: usize,
    size: usize,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

impl JImage {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        // SAFETY: the map is read-only, and a JDK's modules file is not
        // modified in place; updates replace the whole file.
        let map = unsafe { Mmap::map(&file)? };
        let image = Self { map };
        if image.u32(0) != Some(MAGIC) {
            return Err(invalid("not a JDK modules file for this machine"));
        }
        Ok(image)
    }

    fn u32(&self, at: usize) -> Option<u32> {
        let b = self.map.get(at..at + 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Calls `f` with the internal name and the data range of every class.
    pub fn each_class(&self, mut f: impl FnMut(&str, Range<usize>)) -> io::Result<()> {
        self.scan(&mut f).ok_or_else(|| invalid("damaged JDK modules file"))
    }

    fn scan(&self, f: &mut impl FnMut(&str, Range<usize>)) -> Option<()> {
        let table = self.u32(16)? as usize;
        let locations_size = self.u32(20)? as usize;
        let strings_size = self.u32(24)? as usize;
        let offsets = HEADER + table * 4;
        let locations = offsets + table * 4;
        let strings = locations + locations_size;
        let data = strings + strings_size;

        let mut name = String::new();
        for i in 0..table {
            let at = locations + self.u32(offsets + i * 4)? as usize;
            let l = self.location(at)?;
            if self.string(strings + l.extension)? != "class" || l.compressed != 0 {
                continue;
            }
            let module = self.string(strings + l.module)?;
            let base = self.string(strings + l.base)?;
            if matches!(module, "modules" | "packages") || base.ends_with("-info") {
                continue;
            }
            name.clear();
            name.push_str(self.string(strings + l.parent)?);
            if !name.is_empty() {
                name.push('/');
            }
            name.push_str(base);
            let start = data + l.offset;
            f(&name, start..start + l.size);
        }
        Some(())
    }

    fn location(&self, mut at: usize) -> Option<Location> {
        let mut l = Location::default();
        loop {
            let head = *self.map.get(at)?;
            let (kind, len) = (head >> 3, (head & 7) as usize + 1);
            if kind == 0 {
                return Some(l);
            }
            let bytes = self.map.get(at + 1..at + 1 + len)?;
            let value = bytes.iter().fold(0, |v, b| v << 8 | *b as usize);
            match kind {
                1 => l.module = value,
                2 => l.parent = value,
                3 => l.base = value,
                4 => l.extension = value,
                5 => l.offset = value,
                6 => l.compressed = value,
                7 => l.size = value,
                _ => {}
            }
            at += 1 + len;
        }
    }

    fn string(&self, at: usize) -> Option<&str> {
        let rest = self.map.get(at..)?;
        let end = rest.iter().position(|b| *b == 0)?;
        std::str::from_utf8(&rest[..end]).ok()
    }

    pub fn bytes(&self, range: Range<usize>) -> Option<&[u8]> {
        self.map.get(range)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classfile::ClassFile;

    /// Builds a tiny image with a single class, a/B.
    fn image(compressed: u8) -> Vec<u8> {
        let strings = b"\0java.base\0a\0B\0class\0";
        let location = [
            1 << 3, 1, 2 << 3, 11, 3 << 3, 13, 4 << 3, 15, 5 << 3, 0, 6 << 3, compressed, 7 << 3, 3, 0,
        ];
        let header =
            [MAGIC, 1 << 16, 0, 1, 1, location.len() as u32, strings.len() as u32, 0, 0];
        let mut out: Vec<u8> = header.iter().flat_map(|v| v.to_le_bytes()).collect();
        out.extend(location);
        out.extend(strings);
        out.extend(b"xyz");
        out
    }

    fn classes(bytes: &[u8], test: &str) -> Vec<(String, Vec<u8>)> {
        let path = std::env::temp_dir().join(format!("featherite-{test}-{}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let image = JImage::open(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let mut out = Vec::new();
        image
            .each_class(|n, r| out.push((n.to_owned(), image.bytes(r).unwrap().to_vec())))
            .unwrap();
        out
    }

    #[test]
    fn lists_classes_with_their_data() {
        assert_eq!(classes(&image(0), "jimage"), [("a/B".to_owned(), b"xyz".to_vec())]);
    }

    #[test]
    fn compressed_entries_are_skipped() {
        assert!(classes(&image(9), "jimage-compressed").is_empty());
    }

    /// Uses the JDK from JAVA_HOME. Run with `cargo test -- --ignored`.
    #[test]
    #[ignore = "needs a JDK in JAVA_HOME"]
    fn reads_a_real_jdk() {
        let home = std::env::var_os("JAVA_HOME").expect("JAVA_HOME is set");
        let image = JImage::open(&Path::new(&home).join("lib/modules")).unwrap();
        let (mut count, mut string) = (0, None);
        image
            .each_class(|name, range| {
                count += 1;
                if name == "java/lang/String" {
                    string = ClassFile::parse(image.bytes(range).unwrap());
                }
            })
            .unwrap();
        assert!(count > 10_000, "only {count} classes");
        assert!(string.unwrap().methods.iter().any(|m| m.name == "isBlank"));
    }
}
