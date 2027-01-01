//! Collects the class files that end up in the same source file.

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
};

use featherite_java::{jar, jimage::JImage};

use crate::Place;

/// A top-level class and everything nested in it.
#[derive(Debug)]
pub struct Family {
    /// Internal name of the top-level class.
    pub top: String,
    /// Names and contents, with the top-level class first.
    pub files: Vec<(String, Vec<u8>)>,
    /// The files on disk that the classes come from.
    pub origins: Vec<PathBuf>,
}

pub fn read(class: &str, place: &Place) -> io::Result<Family> {
    if !is_safe(class) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    match place {
        Place::Jar(path) => {
            let mut found = HashMap::new();
            jar::each_entry(path, |name, entry| {
                if let Some(name) = name.strip_suffix(".class").filter(|n| may_belong(n, class)) {
                    found.entry(name.to_owned()).or_insert(entry);
                }
            })?;
            family(class, found, vec![path.clone()], |_, e| jar::read_entry(path, e))
        }
        Place::Jdk(home) => {
            let path = modules(home);
            let image = JImage::open(&path)?;
            let mut found = HashMap::new();
            image.each_class(|name, range| {
                if may_belong(name, class) {
                    found.entry(name.to_owned()).or_insert(range);
                }
            })?;
            family(class, found, vec![path], |_, range| {
                image.bytes(range).map(<[u8]>::to_vec).ok_or_else(|| io::ErrorKind::InvalidData.into())
            })
        }
        Place::Folder(root) => {
            let (package, _) = class.rsplit_once('/').unwrap_or_default();
            let mut found = HashMap::new();
            for entry in fs::read_dir(root.join(package))?.flatten() {
                let file = entry.file_name();
                let Some(simple) = file.to_str().and_then(|n| n.strip_suffix(".class")) else { continue };
                let name = if package.is_empty() { simple.into() } else { format!("{package}/{simple}") };
                if may_belong(&name, class) {
                    found.insert(name, entry.path());
                }
            }
            let mut family = family(class, found, Vec::new(), |_, path| fs::read(path))?;
            family.origins =
                family.files.iter().map(|(name, _)| root.join(format!("{name}.class"))).collect();
            Ok(family)
        }
    }
}

pub fn modules(home: &Path) -> PathBuf {
    home.join("lib/modules")
}

/// The name becomes a path later, so it must stay inside its folder.
fn is_safe(name: &str) -> bool {
    !name.contains(['\\', ':', '\0']) && name.split('/').all(|p| !matches!(p, "" | "." | ".."))
}

/// Names that could be the class around `class`, the outermost first, and
/// then `class` itself.
pub fn candidates(class: &str) -> impl Iterator<Item = &str> {
    let simple = class.rfind('/').map_or(0, |i| i + 1);
    let cuts = class[simple..].match_indices('$').map(move |(i, _)| simple + i);
    cuts.filter(move |i| *i > simple).map(|i| &class[..i]).chain([class])
}

/// A quick check, so that only few names are kept.
fn may_belong(name: &str, class: &str) -> bool {
    let first = candidates(class).next().unwrap_or(class);
    is_in(name, first) && is_safe(name)
}

fn is_in(name: &str, top: &str) -> bool {
    name.strip_prefix(top).is_some_and(|rest| rest.is_empty() || rest.starts_with('$'))
}

fn family<T>(
    class: &str,
    found: HashMap<String, T>,
    origins: Vec<PathBuf>,
    read: impl Fn(&str, T) -> io::Result<Vec<u8>>,
) -> io::Result<Family> {
    // A dollar sign doesn't always mean nesting, so the outer class has to
    // exist.
    let top = candidates(class)
        .find(|c| found.contains_key(*c))
        .ok_or(io::ErrorKind::NotFound)?
        .to_owned();
    let mut names: Vec<_> = found.into_iter().filter(|(name, _)| is_in(name, &top)).collect();
    names.sort_by(|a, b| a.0.cmp(&b.0));
    let mut files = Vec::with_capacity(names.len());
    for (name, place) in names {
        match read(&name, place) {
            Ok(bytes) => files.push((name, bytes)),
            Err(e) if name == top => return Err(e),
            Err(_) => {}
        }
    }
    Ok(Family { top, files, origins })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{temp::Folder, testing};

    fn names(f: &Family) -> Vec<&str> {
        f.files.iter().map(|(n, _)| n.as_str()).collect()
    }

    #[test]
    fn a_nested_class_brings_its_whole_file() {
        let folder = Folder::new("family").unwrap();
        let jar = testing::shop_jar(&folder.path().join("shop.jar"));
        for class in ["fixture/Shop", "fixture/Shop$Shelf$Slot", "fixture/Shop$1"] {
            let family = read(class, &Place::Jar(jar.clone())).unwrap();
            assert_eq!(family.top, "fixture/Shop");
            assert_eq!(names(&family), testing::SHOP);
            assert_eq!(family.files[0].1, testing::class("fixture/Shop"));
            assert_eq!(family.origins, [jar.as_path()]);
        }
    }

    #[test]
    fn folders_work_like_jars() {
        let place = Place::Folder(testing::fixtures().join("classes"));
        let family = read("fixture/Shop$Color", &place).unwrap();
        assert_eq!(names(&family), testing::SHOP);
        assert!(family.origins.iter().all(|p| p.is_file()));
    }

    #[test]
    fn dollar_signs_without_an_outer_class() {
        let place = Place::Folder(testing::fixtures().join("classes"));
        assert_eq!(names(&read("fixture/$Odd$Name", &place).unwrap()), ["fixture/$Odd$Name"]);
    }

    #[test]
    fn names_that_leave_the_folder_are_refused() {
        let place = Place::Folder(testing::fixtures().join("classes"));
        for name in ["../classes/fixture/Shop", "/etc/passwd", "a//b", "", "fixture\\Shop", "./x"] {
            assert_eq!(read(name, &place).unwrap_err().kind(), io::ErrorKind::InvalidInput, "{name}");
        }
        assert_eq!(read("fixture/Shopping", &place).unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn similar_names_are_not_mixed_up() {
        assert!(is_in("a/Shop$X", "a/Shop") && !is_in("a/Shopping", "a/Shop"));
    }
}
