//! All classes a project can use. Only names and positions are kept in
//! memory; a class is read from its jar when somebody asks for it.

use std::{
    fmt, fs, io,
    ops::Range,
    path::{Path, PathBuf},
};

use crate::{
    classfile::ClassFile,
    jar::{self, JarEntry},
    jimage::JImage,
    types::simple_name,
};

enum Source {
    Jdk(JImage),
    Jar(PathBuf),
    Folder(PathBuf),
}

enum Place {
    Jdk(Range<usize>),
    Jar(JarEntry),
    Folder,
}

struct Entry {
    /// Position of the name in `ClassPath::names`.
    start: u32,
    len: u16,
    source: u16,
    place: Place,
}

#[derive(Default)]
pub struct ClassPath {
    sources: Vec<Source>,
    /// Every class name, one after the other.
    names: String,
    /// Sorted by name once `finish` ran.
    entries: Vec<Entry>,
    /// Entry numbers sorted by lower-case simple name.
    by_simple_name: Vec<u32>,
}

impl fmt::Debug for ClassPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ClassPath({} classes)", self.entries.len())
    }
}

impl ClassPath {
    /// Indexes a JDK and then the jars and class folders in order. Anything
    /// unreadable is skipped and reported, so one bad jar can't block the rest.
    pub fn load(jdk: Option<&Path>, paths: &[PathBuf]) -> (Self, Vec<(PathBuf, io::Error)>) {
        let mut cp = Self::default();
        let mut problems = Vec::new();
        if let Some(home) = jdk {
            let file = home.join("lib/modules");
            if let Err(e) = cp.add_jdk(&file) {
                problems.push((file, e));
            }
        }
        for path in paths {
            let result = if path.is_dir() { cp.add_folder(path) } else { cp.add_jar(path) };
            if let Err(e) = result {
                problems.push((path.clone(), e));
            }
        }
        cp.finish();
        (cp, problems)
    }

    fn push(&mut self, name: &str, place: Place) {
        // Anonymous classes can't be named in source.
        let anonymous = name.rsplit_once('$').is_some_and(|(_, n)| n.starts_with(|c: char| c.is_ascii_digit()));
        let (Ok(start), Ok(len)) = (u32::try_from(self.names.len()), u16::try_from(name.len()))
        else {
            return;
        };
        if !anonymous {
            self.names.push_str(name);
            self.entries.push(Entry { start, len, source: self.sources.len() as u16, place });
        }
    }

    fn add_jdk(&mut self, file: &Path) -> io::Result<()> {
        let image = JImage::open(file)?;
        image.each_class(|name, range| self.push(name, Place::Jdk(range)))?;
        self.sources.push(Source::Jdk(image));
        Ok(())
    }

    fn add_jar(&mut self, path: &Path) -> io::Result<()> {
        jar::each_entry(path, |name, entry| {
            if let Some(name) = name.strip_suffix(".class") {
                if !name.starts_with("META-INF/") && !name.ends_with("-info") {
                    self.push(name, Place::Jar(entry));
                }
            }
        })?;
        self.sources.push(Source::Jar(path.to_owned()));
        Ok(())
    }

    fn add_folder(&mut self, root: &Path) -> io::Result<()> {
        let mut folders = vec![root.to_owned()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder)?.flatten() {
                let path = entry.path();
                if entry.file_type()?.is_dir() {
                    folders.push(path);
                } else if path.extension().is_some_and(|e| e == "class") {
                    let relative = path.strip_prefix(root).unwrap().with_extension("");
                    let name = relative.to_string_lossy().replace('\\', "/");
                    if !name.ends_with("-info") {
                        self.push(&name, Place::Folder);
                    }
                }
            }
        }
        self.sources.push(Source::Folder(root.to_owned()));
        Ok(())
    }

    fn finish(&mut self) {
        let names = std::mem::take(&mut self.names);
        let name = |e: &Entry| &names[e.start as usize..e.start as usize + e.len as usize];
        // The sort is stable, so the first source on the class path wins.
        self.entries.sort_by(|a, b| name(a).cmp(name(b)));
        self.entries.dedup_by(|b, a| name(a) == name(b));
        self.entries.shrink_to_fit();
        let mut order: Vec<u32> = (0..self.entries.len() as u32).collect();
        order.sort_by_cached_key(|i| simple_name(name(&self.entries[*i as usize])).to_lowercase());
        self.by_simple_name = order;
        self.names = names;
    }

    fn name(&self, e: &Entry) -> &str {
        &self.names[e.start as usize..e.start as usize + e.len as usize]
    }

    /// Where classes come from, in class path order. None is the JDK.
    pub fn libraries(&self) -> Vec<Option<&Path>> {
        self.sources
            .iter()
            .map(|s| match s {
                Source::Jdk(_) => None,
                Source::Jar(p) | Source::Folder(p) => Some(p.as_path()),
            })
            .collect()
    }

    /// Names of the top-level classes of one library, in order.
    pub fn classes_of(&self, library: usize) -> Vec<String> {
        let own = self.entries.iter().filter(|e| usize::from(e.source) == library);
        own.map(|e| self.name(e)).filter(|n| !n.contains('$')).map(str::to_owned).collect()
    }

    /// Number of the library that a class is taken from.
    pub fn library_of(&self, class: &str) -> Option<usize> {
        self.find(class).map(|e| e.source.into())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn find(&self, name: &str) -> Option<&Entry> {
        let i = self.entries.binary_search_by(|e| self.name(e).cmp(name)).ok()?;
        Some(&self.entries[i])
    }

    pub fn contains(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    pub fn class(&self, name: &str) -> Option<ClassFile> {
        let entry = self.find(name)?;
        match (&self.sources[entry.source as usize], &entry.place) {
            (Source::Jdk(image), Place::Jdk(range)) => ClassFile::parse(image.bytes(range.clone())?),
            (Source::Jar(path), Place::Jar(e)) => ClassFile::parse(&jar::read_entry(path, *e).ok()?),
            (Source::Folder(root), Place::Folder) => {
                ClassFile::parse(&fs::read(root.join(format!("{name}.class"))).ok()?)
            }
            _ => None,
        }
    }

    /// Internal names of classes whose simple name starts with `prefix`,
    /// ignoring case, in alphabetical order.
    pub fn with_prefix(&self, prefix: &str) -> impl Iterator<Item = &str> {
        let prefix = prefix.to_lowercase();
        let simple = |i: &u32| simple_name(self.name(&self.entries[*i as usize])).to_lowercase();
        let start = self.by_simple_name.partition_point(|i| simple(i) < prefix);
        self.by_simple_name[start..]
            .iter()
            .take_while(move |i| simple(i).starts_with(&prefix))
            .map(|i| self.name(&self.entries[*i as usize]))
    }

    /// Internal names that start with `prefix`, which is case sensitive.
    pub fn below<'a>(&'a self, prefix: &str) -> impl Iterator<Item = &'a str> {
        let prefix = prefix.to_owned();
        let start = self.entries.partition_point(|e| self.name(e) < prefix.as_str());
        self.entries[start..]
            .iter()
            .map(|e| self.name(e))
            .take_while(move |n| n.starts_with(&prefix))
    }

    /// Internal names of the top-level classes directly inside a package.
    pub fn in_package<'a>(&'a self, package: &str) -> impl Iterator<Item = &'a str> {
        let prefix = format!("{package}/");
        let len = prefix.len();
        self.below(&prefix).filter(move |n| !n[len..].contains(['/', '$']))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
    }

    #[test]
    fn finds_classes_in_a_jar() {
        let (cp, problems) = ClassPath::load(None, &[fixtures().join("sample.jar")]);
        assert!(problems.is_empty());
        assert_eq!(cp.len(), 2);
        assert_eq!(cp.class("fixture/Sample").unwrap().name, "fixture/Sample");
        assert!(cp.class("fixture/Missing").is_none());
        assert_eq!(cp.with_prefix("sAm").collect::<Vec<_>>(), ["fixture/Sample"]);
        assert_eq!(cp.with_prefix("col").collect::<Vec<_>>(), ["fixture/Sample$Color"]);
        assert_eq!(cp.in_package("fixture").collect::<Vec<_>>(), ["fixture/Sample"]);
    }

    #[test]
    fn reads_class_folders_and_drops_duplicates() {
        let root = std::env::temp_dir().join(format!("featherite-cp-{}", std::process::id()));
        fs::create_dir_all(root.join("fixture")).unwrap();
        fs::copy(fixtures().join("classes/Sample.class"), root.join("fixture/Sample.class")).unwrap();
        let (cp, _) = ClassPath::load(None, &[root.clone(), fixtures().join("sample.jar")]);
        assert_eq!(cp.len(), 2);
        assert!(cp.class("fixture/Sample").is_some());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn libraries_list_their_own_classes() {
        let jar = fixtures().join("sample.jar");
        let (cp, _) = ClassPath::load(None, std::slice::from_ref(&jar));
        assert_eq!(cp.libraries(), [Some(jar.as_path())]);
        assert_eq!(cp.classes_of(0), ["fixture/Sample"]);
        assert_eq!(cp.library_of("fixture/Sample$Color"), Some(0));
        assert_eq!(cp.library_of("nope"), None);
    }

    #[test]
    fn bad_jars_are_reported_and_skipped() {
        let bad = fixtures().join("classes/Sample.java");
        let (cp, problems) = ClassPath::load(None, &[bad.clone(), fixtures().join("sample.jar")]);
        assert_eq!(problems[0].0, bad);
        assert_eq!(cp.len(), 2);
    }

    /// Uses the JDK from JAVA_HOME, and the jars in FEATHERITE_JARS if set.
    #[test]
    #[ignore = "needs a JDK in JAVA_HOME"]
    fn indexes_a_real_jdk_quickly() {
        let home = PathBuf::from(std::env::var_os("JAVA_HOME").expect("JAVA_HOME is set"));
        let jars = std::env::var_os("FEATHERITE_JARS")
            .map_or_else(Vec::new, |v| std::env::split_paths(&v).collect());
        let started = std::time::Instant::now();
        let (cp, problems) = ClassPath::load(Some(&home), &jars);
        println!(
            "{} classes from the JDK and {} jars in {:?}, {} KB of names, {} problems",
            cp.len(),
            jars.len(),
            started.elapsed(),
            cp.names.len() / 1024,
            problems.len()
        );
        assert!(cp.with_prefix("arraylist").any(|n| n == "java/util/ArrayList"));
        assert!(cp.class("java/util/ArrayList").is_some());
    }
}
