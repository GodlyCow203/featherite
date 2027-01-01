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
