//! Shows readable Java for classes that only exist compiled.

mod cache;
mod classes;
mod declaration;
mod hash;
mod outline;
mod sources;
mod temp;
#[cfg(test)]
mod testing;
mod tool;

use std::{
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

use featherite_java::{classfile::ClassFile, model::ClassInfo};

use cache::Cache;
use classes::Family;
use tool::{Failure, Tool};

pub use declaration::{declaration, Member};
pub use outline::outline;
pub use sources::Library;

const CACHE_LIMIT: u64 = 50 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Real source, from a sources jar or the JDK.
    Sources,
    Decompiled,
    /// Only the declarations.
    Outline,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub text: String,
    pub origin: Origin,
    /// Why there are only declarations, as a sentence for the user.
    pub note: Option<String>,
}

/// Where a class was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Jar(PathBuf),
    /// The home folder of a JDK.
    Jdk(PathBuf),
    Folder(PathBuf),
}

pub struct Decompiler {
    jdk: Option<PathBuf>,
    tool: Tool,
    cache: Cache,
    /// One decompiler at a time, to keep the memory use low.
    running: Mutex<()>,
}

impl Decompiler {
    /// `cache` is a folder for the decompiler program and its results. It is
    /// created when it is needed.
    pub fn new(jdk: Option<PathBuf>, cache: PathBuf) -> Self {
        Self {
            jdk,
            tool: Tool::new(&cache),
            cache: Cache::new(cache.join("decompiled"), CACHE_LIMIT),
            running: Mutex::new(()),
        }
    }

    /// The source file that contains `class`, an internal name such as
    /// `java/util/Map$Entry`. Can take up to half a minute.
    pub fn source(&self, class: &str, place: &Place) -> Source {
        let family = match classes::read(class, place) {
            Ok(family) => family,
            Err(e) => return unreadable(class, place, &e),
        };
        if let Some(text) = sources::find(&family.top, place) {
            return Source { text, origin: Origin::Sources, note: None };
        }
        match self.decompile(&family) {
            Ok(text) => Source { text, origin: Origin::Decompiled, note: None },
            Err(why) => only_declarations(&family, &why),
        }
    }

    fn decompile(&self, family: &Family) -> Result<String, Failure> {
        let key = self.cache.key(family, &self.tool.sha256);
        let cached = || self.cache.get(key.as_ref()?);
        if let Some(text) = cached() {
            return Ok(text);
        }
        let _turn = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        // Somebody else may have asked for the same class in the meantime.
        if let Some(text) = cached() {
            return Ok(text);
        }
        let text = self.tool.run(self.jdk.as_deref(), family)?;
        if let Some(key) = &key {
            self.cache.put(key, &text);
        }
        Ok(text)
    }

    /// The real source of the file that a class is in, with its comments.
    /// None if only the compiled class is there.
    pub fn real_source(class: &str, place: &Place) -> Option<String> {
        classes::candidates(class).find_map(|top| sources::find(top, place))
    }

    /// Whether the decompiler program is on disk and intact. Reads the whole
    /// file, so don't ask on every frame.
    pub fn tool_ready(&self) -> bool {
        self.tool.check().is_ok()
    }

    /// Downloads the decompiler program. Only call this after the user
    /// agreed.
    pub fn install_tool(&self) -> Result<(), String> {
        self.tool.install()
    }
}

fn only_declarations(family: &Family, why: &Failure) -> Source {
    let mut classes =
        family.files.iter().filter_map(|(_, bytes)| ClassFile::parse(bytes)).map(ClassInfo::from);
    match classes.next().filter(|c| c.name == family.top) {
        Some(top) => Source {
            text: outline(&top, &classes.collect::<Vec<_>>()),
            origin: Origin::Outline,
            note: Some(format!("Only declarations are shown because {why}.")),
        },
        None => nothing(&family.top, "its class file is damaged"),
    }
}

fn unreadable(class: &str, place: &Place, error: &std::io::Error) -> Source {
    let sources = classes::candidates(class).find_map(|top| sources::find(top, place));
    match sources {
        Some(text) => Source { text, origin: Origin::Sources, note: None },
        None if error.kind() == std::io::ErrorKind::NotFound => {
            nothing(class, &format!("it is no longer in {}", location(place).display()))
        }
        None => nothing(class, &format!("{} can't be read", location(place).display())),
    }
}

fn location(place: &Place) -> &Path {
    match place {
        Place::Jar(path) | Place::Jdk(path) | Place::Folder(path) => path,
    }
}

fn nothing(class: &str, why: &str) -> Source {
    let name = class.replace('/', ".");
    let note = format!("{name} can't be shown because {why}.").replace(['\n', '\r'], " ");
    Source { text: format!("// {note}\n"), origin: Origin::Outline, note: Some(note) }
}

#[cfg(all(test, unix))]
mod tests;
