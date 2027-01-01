//! Lists and reads entries of jar files without unpacking them.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

use flate2::read::DeflateDecoder;

const LOCAL_HEADER: usize = 30;
const CENTRAL_HEADER: usize = 46;
const END_RECORD: usize = 22;

/// Where an entry is stored. Cheap to keep for every class of a library.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JarEntry {
    offset: u32,
    compressed: u32,
    size: u32,
    deflated: bool,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn u16_at(b: &[u8], at: usize) -> usize {
    u16::from_le_bytes([b[at], b[at + 1]]).into()
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Calls `f` with the path of every readable file in the jar.
pub fn each_entry(path: &Path, mut f: impl FnMut(&str, JarEntry)) -> io::Result<()> {
    let mut file = File::open(path)?;
    let directory = read_directory(&mut file)?;
    let mut at = 0;
    while let Some(head) = directory.get(at..at + CENTRAL_HEADER) {
        if !head.starts_with(b"PK\x01\x02") {
            break;
        }
        let (name_len, extra, comment) = (u16_at(head, 28), u16_at(head, 30), u16_at(head, 32));
        let name_start = at + CENTRAL_HEADER;
        let name = directory
            .get(name_start..name_start + name_len)
            .ok_or_else(|| invalid("jar directory is cut off"))?;
        let method = u16_at(head, 10);
        let encrypted = u16_at(head, 8) & 1 != 0;
        if let (Ok(name), 0 | 8, false) = (std::str::from_utf8(name), method, encrypted) {
            if !name.ends_with('/') {
                let entry = JarEntry {
                    offset: u32_at(head, 42),
                    compressed: u32_at(head, 20),
                    size: u32_at(head, 24),
                    deflated: method == 8,
                };
                f(name, entry);
            }
        }
        at = name_start + name_len + extra + comment;
    }
    Ok(())
}

fn read_directory(file: &mut File) -> io::Result<Vec<u8>> {
    let len = file.seek(SeekFrom::End(0))?;
    // The end record is last, followed only by a comment of up to 64 KB.
    let tail_len = len.min((END_RECORD + 0xFFFF) as u64);
    file.seek(SeekFrom::Start(len - tail_len))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;
    let at = (0..=tail.len().saturating_sub(END_RECORD))
        .rev()
        .find(|i| tail[*i..].starts_with(b"PK\x05\x06"))
        .ok_or_else(|| invalid("not a jar file"))?;
    let end = tail.get(at..at + END_RECORD).ok_or_else(|| invalid("jar file is cut off"))?;
    let (size, offset) = (u32_at(end, 12), u32_at(end, 16));
    if u64::from(offset) + u64::from(size) > len {
        return Err(invalid("jar directory is outside the file"));
    }
    file.seek(SeekFrom::Start(offset.into()))?;
    let mut directory = vec![0; size as usize];
    file.read_exact(&mut directory)?;
    Ok(directory)
}

pub fn read_entry(path: &Path, entry: JarEntry) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(entry.offset.into()))?;
    let mut head = [0; LOCAL_HEADER];
    file.read_exact(&mut head)?;
    if !head.starts_with(b"PK\x03\x04") {
        return Err(invalid("jar changed since it was indexed"));
    }
    file.seek(SeekFrom::Current((u16_at(&head, 26) + u16_at(&head, 28)) as i64))?;
    let data = file.take(entry.compressed.into());
    // The size comes from the file, so it only limits reading and is never
    // used to reserve memory up front.
    let mut out = Vec::new();
    if entry.deflated {
        DeflateDecoder::new(data).take(entry.size.into()).read_to_end(&mut out)?;
    } else {
        let mut data = data;
        data.read_to_end(&mut out)?;
    }
    if out.len() != entry.size as usize {
        return Err(invalid("jar entry is damaged"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classfile::ClassFile;

    fn sample() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample.jar")
    }

    #[test]
    fn reads_packed_and_stored_entries() {
        let mut entries = Vec::new();
        each_entry(&sample(), |name, e| entries.push((name.to_owned(), e))).unwrap();
        let names: Vec<_> = entries.iter().map(|e| e.0.as_str()).collect();
        assert_eq!(
            names,
            ["fixture/Sample.class", "fixture/Sample$Color.class", "META-INF/versions/21/fixture/Sample.class"]
        );
        assert!(entries[0].1.deflated && !entries[1].1.deflated);
        for (_, e) in &entries[..2] {
            assert!(ClassFile::parse(&read_entry(&sample(), *e).unwrap()).is_some());
        }
    }

    #[test]
    fn other_files_are_refused() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/jar.rs");
        assert!(each_entry(&source, |_, _| {}).is_err());
    }
}
