//! Turns files that are no plain text into text that can be read: Minecraft
//! data, packed logs, other encodings and, if nothing else fits, bytes.

use std::{fmt::Write, fs, io::Read, path::Path};

use flate2::read::{GzDecoder, ZlibDecoder};

/// Unpacked. A small file can claim to be endless.
const MOST: u64 = 64 * 1024 * 1024;
/// Characters that are shown.
const MOST_TEXT: usize = 20 * 1024 * 1024;
const MOST_NUMBERS: usize = 256;
const DEEPEST: usize = 512;

pub struct Preview {
    pub text: String,
    /// Says what this is, above the text.
    pub note: String,
    /// A name with the ending that the colours depend on.
    pub like: String,
}

fn unpack(from: impl Read) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    from.take(MOST + 1).read_to_end(&mut out).ok()?;
    (out.len() as u64 <= MOST).then_some(out)
}

/// None if the file is normal text, or nothing that is known here.
pub fn read(path: &Path) -> Option<Preview> {
    let length = fs::metadata(path).ok().filter(fs::Metadata::is_file)?.len();
    if length > MOST {
        return None;
    }
    let data = fs::read(path).ok()?;
    let name = path.file_name()?.to_string_lossy().into_owned();
    let preview = |text, note: &str, like: &str| Some(Preview { text, note: note.to_owned(), like: like.to_owned() });
    if name.ends_with(".mca") || name.ends_with(".mcr") {
        return preview(region(&data)?, "The chunks in this part of a Minecraft world.", "chunks.txt");
    }
    let packed = match data.get(..2)? {
        [0x1f, 0x8b] => Some(unpack(GzDecoder::new(&data[..]))?),
        [0x78, 0x01 | 0x5e | 0x9c | 0xda] => unpack(ZlibDecoder::new(&data[..])),
        _ => None,
    };
    let inside = packed.as_ref().unwrap_or(&data);
    if let Some(text) = nbt(inside) {
        return preview(text, "Minecraft data, shown as text. It can be read here, but not changed.", "data.snbt");
    }
    if packed.is_some() {
        let text = String::from_utf8(packed?).ok().filter(|t| !t.contains('\0'))?;
        let like = name.strip_suffix(".gz").unwrap_or(&name);
        return preview(text, "Unpacked from a .gz file. It can be read here, but not changed.", like);
    }
    let wide = |order: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = data[2..].chunks_exact(2).map(|b| order([b[0], b[1]])).collect();
        String::from_utf16(&units).ok()
    };
    let text = match data[..2] {
        [0xff, 0xfe] => wide(u16::from_le_bytes),
        [0xfe, 0xff] => wide(u16::from_be_bytes),
        _ => None,
    };
    if let Some(text) = text {
        return preview(text, "This file is in UTF-16. It can be read here, but not changed.", &name);
    }
    // Every byte is a letter in Latin-1, so only files without control
    // characters are taken for it.
    let control = |b: &u8| *b < 32 && !matches!(b, b'\n' | b'\r' | b'\t' | 0x0c | 0x1b) || *b == 127;
    if std::str::from_utf8(&data).is_err() && !data.iter().any(control) {
        let text = data.iter().map(|b| *b as char).collect();
        return preview(text, "This file is in an old encoding (Latin-1). It can be read here, but not changed.", &name);
    }
    None
}

/// The start of any file as numbers and letters.
pub fn bytes(path: &Path) -> Option<Preview> {
    const SHOWN: u64 = 256 * 1024;
    let length = fs::metadata(path).ok()?.len();
    let mut data = Vec::new();
    fs::File::open(path).ok()?.take(SHOWN).read_to_end(&mut data).ok()?;
    let mut text = String::with_capacity(data.len() * 5);
    for (i, row) in data.chunks(16).enumerate() {
        let _ = write!(text, "{:08x}  ", i * 16);
        for column in 0..16 {
            match row.get(column) {
                Some(b) => {
                    let _ = write!(text, "{b:02x} ");
                }
                None => text.push_str("   "),
            }
            if column == 7 {
                text.push(' ');
            }
        }
        text.push(' ');
        text.extend(row.iter().map(|b| if (32..127).contains(b) { *b as char } else { '.' }));
        text.push('\n');
    }
    let note = if length > SHOWN { "The first 256 KB as bytes." } else { "The whole file as bytes." };
    Some(Preview { text, note: note.to_owned(), like: "bytes.txt".to_owned() })
}

// ---------------------------------------------------------------- NBT

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
    out: String,
}

/// Minecraft's data format as text. None if it is something else.
fn nbt(data: &[u8]) -> Option<String> {
    // A file holds one compound, with a name that is nearly always empty.
    if data.first() != Some(&10) {
        return None;
    }
    let mut r = Reader { data, at: 1, out: String::new() };
    let name = r.string()?;
    if !name.is_empty() {
        let _ = writeln!(r.out, "# {}", name.replace('\n', " "));
    }
    r.value(10, 0)?;
    r.out.push('\n');
    Some(r.out)
}

impl Reader<'_> {
    fn take(&mut self, count: usize) -> Option<&[u8]> {
        let part = self.data.get(self.at..self.at.checked_add(count)?)?;
        self.at += count;
        Some(part)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn length(&mut self) -> Option<usize> {
        // Some programs write -1 for an empty list.
        Some(i32::from_be_bytes(self.array()?).max(0) as usize)
    }

    fn string(&mut self) -> Option<String> {
        let length = u16::from_be_bytes(self.array()?);
        // Java writes some signs in its own way, which is close to UTF-8.
        Some(String::from_utf8_lossy(self.take(usize::from(length))?).into_owned())
    }

    fn quoted(&mut self, text: &str) {
        self.out.push('"');
        for c in text.chars() {
            match c {
                '"' => self.out.push_str("\\\""),
                '\\' => self.out.push_str("\\\\"),
                '\n' => self.out.push_str("\\n"),
                c if c.is_control() => {
                    let _ = write!(self.out, "\\u{:04x}", c as u32);
                }
                c => self.out.push(c),
            }
        }
        self.out.push('"');
    }

    fn line(&mut self, depth: usize) {
        self.out.push('\n');
        self.out.extend(std::iter::repeat_n("  ", depth));
    }

    fn value(&mut self, kind: u8, depth: usize) -> Option<()> {
        if depth > DEEPEST || self.out.len() > MOST_TEXT {
            return None;
        }
        // Writing into a String never fails.
        let _ = match kind {
            1 => {
                let n = i8::from_be_bytes(self.array()?);
                write!(self.out, "{n}b")
            }
            2 => {
                let n = i16::from_be_bytes(self.array()?);
                write!(self.out, "{n}s")
            }
            3 => {
                let n = i32::from_be_bytes(self.array()?);
                write!(self.out, "{n}")
            }
            4 => {
                let n = i64::from_be_bytes(self.array()?);
                write!(self.out, "{n}L")
            }
            5 => {
                let n = f32::from_be_bytes(self.array()?);
                write!(self.out, "{n}f")
            }
            6 => {
                let n = f64::from_be_bytes(self.array()?);
                write!(self.out, "{n}d")
            }
            7 => return self.numbers("B", 1, |b| i64::from(b[0] as i8)),
            8 => {
                let text = self.string()?;
                self.quoted(&text);
                Ok(())
            }
            9 => return self.list(depth),
            10 => return self.compound(depth),
            11 => return self.numbers("I", 4, |b| i64::from(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))),
            12 => return self.numbers("L", 8, |b| b.iter().fold(0, |n, b| n << 8 | i64::from(*b))),
            _ => return None,
        };
        Some(())
    }

    fn numbers(&mut self, name: &str, size: usize, number: fn(&[u8]) -> i64) -> Option<()> {
        let count = self.length()?;
        let data = self.take(count.checked_mul(size)?)?;
        let shown: Vec<String> = data.chunks_exact(size).take(MOST_NUMBERS).map(|b| number(b).to_string()).collect();
        let _ = write!(self.out, "[{name}; {}", shown.join(", "));
        if count > MOST_NUMBERS {
            let _ = write!(self.out, ", ... {} more", count - MOST_NUMBERS);
        }
        self.out.push(']');
        Some(())
    }

    fn list(&mut self, depth: usize) -> Option<()> {
        let kind = self.array::<1>()?[0];
        let count = self.length()?;
        // Every entry needs a byte, except for those of an empty kind.
        if count == 0 || kind == 0 {
            self.out.push_str("[]");
            return Some(());
        }
        // Short numbers such as positions fit into one line.
        let small = (1..=6).contains(&kind) && count <= 16;
        self.out.push('[');
        for i in 0..count {
            if i > 0 {
                self.out.push_str(if small { ", " } else { "," });
            }
            if !small {
                self.line(depth + 1);
            }
            self.value(kind, depth + 1)?;
        }
        if !small {
            self.line(depth);
        }
        self.out.push(']');
        Some(())
    }

    fn compound(&mut self, depth: usize) -> Option<()> {
        self.out.push('{');
        let mut first = true;
        loop {
            let kind = self.array::<1>()?[0];
            if kind == 0 {
                break;
            }
            if !std::mem::replace(&mut first, false) {
                self.out.push(',');
            }
            self.line(depth + 1);
            let name = self.string()?;
            let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+');
            if !name.is_empty() && name.chars().all(plain) {
                self.out.push_str(&name);
            } else {
                self.quoted(&name);
            }
            self.out.push_str(": ");
            self.value(kind, depth + 1)?;
        }
        if !first {
            self.line(depth);
        }
        self.out.push('}');
        Some(())
    }
}

/// Which chunks a region file has. All of their data would be far too much.
fn region(data: &[u8]) -> Option<String> {
    let number = |at: usize| Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?));
    let mut rows = Vec::new();
    for i in 0..1024usize {
        let place = number(i * 4)?;
        if place == 0 {
            continue;
        }
        let size = number((place >> 8) as usize * 4096).unwrap_or(0);
        rows.push(format!("{:>5} {:>5}  {:>9.1} KB", i % 32, i / 32, f64::from(size) / 1024.0));
    }
    let count = rows.len();
    Some(format!("{count} of 1024 chunks\n\n    x     z       size\n{}\n", rows.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write as _;

    /// `{Data: {name: "a\"b", pos: [1.5d, -2d], big: [B; 1, ...], empty: [], "odd key": 1b}}`
    fn sample() -> Vec<u8> {
        let mut out = vec![10, 0, 0];
        let mut tag = |kind: u8, name: &str, data: &[u8]| {
            out.push(kind);
            out.extend((name.len() as u16).to_be_bytes());
            out.extend(name.as_bytes());
            out.extend(data);
        };
        tag(10, "Data", &[]);
        tag(8, "name", b"\x00\x03a\"b");
        let pos = [&[6, 0, 0, 0, 2][..], &1.5f64.to_be_bytes(), &(-2f64).to_be_bytes()].concat();
        tag(9, "pos", &pos);
        tag(7, "big", &[&300i32.to_be_bytes()[..], &[1; 300]].concat());
        tag(9, "empty", &[0, 0, 0, 0, 0]);
        tag(1, "odd key", &[255]);
        out.extend([0, 0]);
        out
    }

    #[test]
    fn minecraft_data_becomes_text() {
        let text = nbt(&sample()).unwrap();
        assert!(text.starts_with("{\n  Data: {\n    name: \"a\\\"b\",\n    pos: [1.5d, -2d],\n    big: [B; 1, 1"), "{text}");
        assert!(text.contains(", ... 44 more],\n    empty: [],\n    \"odd key\": -1b\n  }\n}\n"), "{text}");
    }

    #[test]
    fn broken_data_is_refused_and_ends() {
        let whole = sample();
        for length in 0..whole.len() - 1 {
            assert!(nbt(&whole[..length]).is_none(), "{length}");
        }
        // A list in a list in a list, and one that claims to be huge.
        let mut deep = vec![10, 0, 0, 9, 0, 0];
        deep.extend([9, 0, 0, 0, 1].repeat(100_000));
        assert!(nbt(&deep).is_none());
        assert!(nbt(&[10, 0, 0, 9, 0, 0, 1, 0x7f, 0xff, 0xff, 0xff]).is_none());
    }

    #[test]
    fn files_are_recognized_by_what_is_inside() {
        let folder = std::env::temp_dir().join(format!("featherite-preview-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let pack = |data: &[u8]| {
            let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
            gz.write_all(data).unwrap();
            gz.finish().unwrap()
        };
        let open = |name: &str, data: &[u8]| {
            let path = folder.join(name);
            fs::write(&path, data).unwrap();
            read(&path).map(|p| (p.text, p.like))
        };
        assert_eq!(open("level.dat", &pack(&sample())).unwrap().1, "data.snbt");
        assert!(open("raw.nbt", &sample()).is_some());
        assert_eq!(open("latest.log.gz", &pack(b"[12:00:00 INFO]: x")).unwrap(), ("[12:00:00 INFO]: x".into(), "latest.log".into()));
        assert_eq!(open("old.txt", b"caf\xe9").unwrap().0, "café");
        assert_eq!(open("wide.txt", b"\xff\xfeh\0i\0").unwrap().0, "hi");
        assert!(open("normal.txt", "é".as_bytes()).is_none() && open("x.bin", &[1, 2, 0, 200]).is_none());
        assert!(open("packed.bin.gz", &pack(&[1, 0, 2])).is_none());
        let shown = bytes(&folder.join("x.bin")).unwrap().text;
        assert!(shown.starts_with("00000000  01 02 00 c8 ") && shown.ends_with("  ....\n"), "{shown:?}");
        fs::remove_dir_all(folder).unwrap();
    }

    /// Opens every file in FEATHERITE_FILES, such as from real worlds.
    #[test]
    #[ignore = "needs paths in FEATHERITE_FILES, one per line"]
    fn real_files() {
        for path in std::env::var("FEATHERITE_FILES").unwrap().lines() {
            let start = std::time::Instant::now();
            let shown = read(Path::new(path));
            let text = shown.as_ref().map_or("refused".into(), |p| format!("{} lines like {}", p.text.lines().count(), p.like));
            println!("{}: {text} in {:?}", Path::new(path).file_name().unwrap().to_string_lossy(), start.elapsed());
        }
    }
}
