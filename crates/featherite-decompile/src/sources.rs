//! Finds the original source of a library or the JDK.

use std::{
    fs,
    path::{Path, PathBuf},
};

use featherite_java::jar;

use crate::Place;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Library {
    pub jar: PathBuf,
}

impl Library {
    /// The sources jar that belongs to this one, if it is on disk: in the
    /// same folder, as in a Maven repository, or in a sibling folder, as in
    /// the Gradle cache.
    pub fn sources(&self) -> Option<PathBuf> {
        let folder = self.jar.parent()?;
        let mut names = vec![format!("{}-sources.jar", self.jar.file_stem()?.to_str()?)];
        if let Some(found) = existing(folder, &names) {
            return Some(found);
        }
        // Maven: name/version/name-version-classifier.jar
        names.extend(from_coordinates(folder));
        if let Some(found) = existing(folder, &names) {
            return Some(found);
        }
        // Gradle: files-2.1/group/name/version/hash/name-version.jar
        let version = folder.parent()?;
        if version.ancestors().nth(3)?.file_name()? != "files-2.1" {
            return None;
        }
        names.extend(from_coordinates(version));
        let mut hashes: Vec<_> = fs::read_dir(version).ok()?.flatten().map(|e| e.path()).collect();
        hashes.sort_unstable();
        hashes.iter().find_map(|hash| existing(hash, &names))
    }
}

/// `name-version-sources.jar` for a folder `name/version`.
fn from_coordinates(version: &Path) -> Option<String> {
    let name = version.parent()?.file_name()?.to_str()?;
    Some(format!("{name}-{}-sources.jar", version.file_name()?.to_str()?))
}

fn existing(folder: &Path, names: &[String]) -> Option<PathBuf> {
    names.iter().map(|n| folder.join(n)).find(|p| p.is_file())
}

/// The source file of a top-level class.
pub fn find(top: &str, place: &Place) -> Option<String> {
    let file = format!("{top}.java");
    match place {
        Place::Jar(jar) => read(&Library { jar: jar.clone() }.sources()?, |name| name == file),
        // Since Java 9 the first folder is the module.
        Place::Jdk(home) => read(&home.join("lib/src.zip"), |name| {
            name.split_once('/').is_some_and(|(_, rest)| rest == file)
        }),
        Place::Folder(_) => None,
    }
}

fn read(zip: &Path, wanted: impl Fn(&str) -> bool) -> Option<String> {
    let mut found = None;
    jar::each_entry(zip, |name, entry| {
        if found.is_none() && wanted(name) {
            found = Some(entry);
        }
    })
    .ok()?;
    let bytes = jar::read_entry(zip, found?).ok()?;
    Some(tidy(&bytes)).filter(|text| !text.trim().is_empty())
}

pub fn tidy(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    text.strip_prefix('\u{feff}').map_or_else(|| text.clone(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{temp::Folder, testing};

    const SOURCE: &[(&str, &[u8])] = &[
        ("fixture/Shopping.java", b"wrong"),
        ("fixture/Shop.java", b"\xef\xbb\xbfclass Shop {\r\n}\r\n"),
    ];

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"").unwrap();
    }

    fn sources(jar: &Path) -> Option<PathBuf> {
        Library { jar: jar.to_owned() }.sources()
    }

    #[test]
    fn next_to_the_jar() {
        let folder = Folder::new("sources").unwrap();
        let jar = folder.path().join("libs/shop.jar");
        touch(&jar);
        assert_eq!(sources(&jar), None);
        testing::jar(&folder.path().join("libs/shop-sources.jar"), SOURCE);
        assert_eq!(find("fixture/Shop", &Place::Jar(jar.clone())).unwrap(), "class Shop {\n}\n");
        assert_eq!(find("fixture/Shop2", &Place::Jar(jar)), None);
    }

    #[test]
    fn in_a_maven_repository() {
        let folder = Folder::new("sources").unwrap();
        let version = folder.path().join("repository/dev/sample/shop/1.2");
        let found = version.join("shop-1.2-sources.jar");
        touch(&found);
        assert_eq!(sources(&version.join("shop-1.2.jar")).as_ref(), Some(&found));
        assert_eq!(sources(&version.join("shop-1.2-linux.jar")).as_ref(), Some(&found));
    }

    #[test]
    fn in_the_gradle_cache() {
        let folder = Folder::new("sources").unwrap();
        let version = folder.path().join("files-2.1/dev.sample/shop/1.2");
        let jar = version.join("aaa/shop-1.2.jar");
        touch(&jar);
        touch(&version.join("bbb/shop-1.2.pom"));
        assert_eq!(sources(&jar), None);
        let found = version.join("ccc/shop-1.2-sources.jar");
        touch(&found);
        assert_eq!(sources(&jar).as_ref(), Some(&found));
        assert_eq!(sources(&version.join("ddd/shop-1.2-all.jar")).as_ref(), Some(&found));
    }

    #[test]
    fn in_the_jdk() {
        let home = Folder::new("sources").unwrap();
        fs::create_dir(home.path().join("lib")).unwrap();
        let files: &[(&str, &[u8])] = &[
            ("java.base/java/lang/Module.java", b"class Module {}"),
            ("java.other/deep/java/lang/String.java", b"wrong"),
            ("java.base/java/lang/String.java", b"class String {}"),
        ];
        testing::jar(&home.path().join("lib/src.zip"), files);
        let place = Place::Jdk(home.path().to_owned());
        assert_eq!(find("java/lang/String", &place).unwrap(), "class String {}");
        assert_eq!(find("lang/String", &place), None);
    }
}
