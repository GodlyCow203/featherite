//! Shared by the tests.

use std::{
    fs,
    path::{Path, PathBuf},
};

pub const SHOP: [&str; 9] = [
    "fixture/Shop",
    "fixture/Shop$1",
    "fixture/Shop$Color",
    "fixture/Shop$Color$1",
    "fixture/Shop$Label",
    "fixture/Shop$Price",
    "fixture/Shop$Shelf",
    "fixture/Shop$Shelf$Slot",
    "fixture/Shop$Till",
];

pub fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

pub fn class(name: &str) -> Vec<u8> {
    fs::read(fixtures().join("classes").join(format!("{name}.class"))).unwrap()
}

/// Writes a jar with uncompressed entries.
pub fn jar(path: &Path, files: &[(&str, &[u8])]) {
    let (mut out, mut directory) = (Vec::new(), Vec::new());
    for (name, data) in files {
        let offset = out.len() as u32;
        let size = data.len() as u32;
        // Nothing here checks the CRC, so it stays zero.
        let mut common = vec![20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        common.extend([size, size].iter().flat_map(|n| n.to_le_bytes()));
        common.extend((name.len() as u16).to_le_bytes());
        common.extend([0, 0]);
        out.extend(b"PK\x03\x04");
        out.extend(&common);
        out.extend(name.as_bytes());
        out.extend(*data);
        directory.extend(b"PK\x01\x02\x14\x00");
        directory.extend(&common);
        directory.extend([0; 10]);
        directory.extend(offset.to_le_bytes());
        directory.extend(name.as_bytes());
    }
    let (start, count) = (out.len() as u32, files.len() as u16);
    out.extend(&directory);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend([count, count].iter().flat_map(|n| n.to_le_bytes()));
    out.extend([directory.len() as u32, start].iter().flat_map(|n| n.to_le_bytes()));
    out.extend([0, 0]);
    fs::write(path, out).unwrap();
}

/// A jar with the sample shop and a class with a similar name.
pub fn shop_jar(path: &Path) -> PathBuf {
    let bytes: Vec<_> = SHOP.iter().map(|n| (format!("{n}.class"), class(n))).collect();
    let mut files: Vec<_> = bytes.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
    files.push(("fixture/Shopping.class", b""));
    jar(path, &files);
    path.to_owned()
}
