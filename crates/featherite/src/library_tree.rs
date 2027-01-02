//! "External Libraries" below the project: the JDK and every jar, down to
//! single classes. The classes of a library are only listed once it is opened.

use std::collections::BTreeMap;

use eframe::egui::{Align, Ui};

use crate::{
    icons::Icon,
    project_tree::{row, Arrow},
};

#[derive(Default)]
struct Package {
    packages: BTreeMap<String, Package>,
    /// Internal names.
    classes: Vec<String>,
    open: bool,
}

struct Library {
    name: String,
    open: bool,
    /// None until the classes were asked for and arrived.
    content: Option<Package>,
    asked: bool,
}

#[derive(Default)]
pub struct LibraryTree {
    open: bool,
    libraries: Vec<Library>,
    /// A package to open as soon as the classes of its library are known.
    wanted: Option<(usize, String)>,
    /// The package that was asked for last, as in `org/bukkit`.
    marked: Option<String>,
    /// The marked row still has to be scrolled to.
    scroll: bool,
}

pub enum Action {
    /// List the classes of the library with this number.
    List(usize),
    /// Show a class. Holds its internal name.
    Open(String),
}

impl Package {
    fn new(classes: Vec<String>) -> Self {
        let mut root = Self::default();
        for class in classes {
            let mut package = &mut root;
            if let Some((path, _)) = class.rsplit_once('/') {
                for part in path.split('/') {
                    package = package.packages.entry(part.to_owned()).or_default();
                }
            }
            package.classes.push(class);
        }
        root.join_single();
        root
    }

    /// `org/bukkit` takes one row if there is nothing else inside `org`.
    fn join_single(&mut self) {
        for (mut name, mut package) in std::mem::take(&mut self.packages) {
            while package.classes.is_empty() && package.packages.len() == 1 {
                let (inner, next) = package.packages.pop_first().expect("there is one");
                name = format!("{name}.{inner}");
                package = next;
            }
            package.join_single();
            self.packages.insert(name, package);
        }
    }

    /// Opens the folders down to a package, and the package itself. Returns
    /// its row, as some rows hold several folders.
    fn reveal(&mut self, wanted: &str) -> Option<String> {
        for (name, package) in &mut self.packages {
            let path = name.replace('.', "/");
            let rest = match wanted.strip_prefix(&path) {
                Some("") => {
                    package.open = true;
                    return Some(path);
                }
                Some(rest) if rest.starts_with('/') => &rest[1..],
                // `org` was wanted, and the row is `org.bukkit`.
                _ if path.starts_with(&format!("{wanted}/")) => {
                    package.open = true;
                    return Some(path);
                }
                _ => continue,
            };
            package.open = true;
            return package.reveal(rest).map(|inner| format!("{path}/{inner}"));
        }
        None
    }

    fn show(&mut self, ui: &mut Ui, depth: usize, place: &Place, above: &str) -> Option<String> {
        let mut clicked = None;
        for (name, package) in &mut self.packages {
            let path = format!("{above}{}", name.replace('.', "/"));
            let marked = place.marked == Some(path.as_str());
            let row = row(ui, depth, name, Icon::Package, Arrow::of(package.open), marked);
            if marked && place.scroll {
                row.scroll_to_me(Some(Align::Center));
            }
            if row.clicked() {
                package.open = !package.open;
            }
            if package.open {
                clicked = package.show(ui, depth + 1, place, &format!("{path}/")).or(clicked);
            }
        }
        for class in &self.classes {
            let name = class.rsplit('/').next().unwrap_or(class);
            let selected = place.active == Some(class);
            if row(ui, depth, name, Icon::Class, Arrow::None, selected).clicked() {
                clicked = Some(class.clone());
            }
        }
        clicked
    }
}

/// What is marked in the tree.
struct Place<'a> {
    active: Option<&'a str>,
    marked: Option<&'a str>,
    scroll: bool,
}

impl LibraryTree {
    /// Shows a package. Returns the library whose classes are needed first.
    pub fn reveal(&mut self, library: usize, package: &str) -> Option<usize> {
        self.open = true;
        let found = self.libraries.get_mut(library)?;
        found.open = true;
        if let Some(content) = &mut found.content {
            self.marked = content.reveal(package).map(|p| format!("{library}:{p}"));
            self.scroll = true;
            return None;
        }
        self.wanted = Some((library, package.to_owned()));
        (!std::mem::replace(&mut found.asked, true)).then_some(library)
    }

    pub fn set_libraries(&mut self, names: Vec<String>) {
        let library = |name| Library { name, open: false, content: None, asked: false };
        self.libraries = names.into_iter().map(library).collect();
    }

    pub fn set_classes(&mut self, index: usize, classes: Vec<String>) {
        if let Some(library) = self.libraries.get_mut(index) {
            library.content = Some(Package::new(classes));
        }
        if let Some((_, package)) = self.wanted.take_if(|w| w.0 == index) {
            self.reveal(index, &package);
        }
    }

    pub fn show(&mut self, ui: &mut Ui, active: Option<&str>) -> Option<Action> {
        if self.libraries.is_empty() {
            return None;
        }
        let title = "External Libraries";
        if row(ui, 0, title, Icon::Library, Arrow::of(self.open), false).clicked() {
            self.open = !self.open;
        }
        if !self.open {
            return None;
        }
        let mut action = None;
        let scroll = std::mem::take(&mut self.scroll);
        for (i, library) in self.libraries.iter_mut().enumerate() {
            let arrow = Arrow::of(library.open);
            if row(ui, 1, &library.name, Icon::Library, arrow, false).clicked() {
                library.open = !library.open;
                if !std::mem::replace(&mut library.asked, true) {
                    action = Some(Action::List(i));
                }
            }
            if let Some(content) = library.content.as_mut().filter(|_| library.open) {
                let marked = self.marked.as_deref().and_then(|m| m.strip_prefix(&format!("{i}:")));
                action = content.show(ui, 2, &Place { active, marked, scroll }, "").map(Action::Open).or(action);
            }
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_are_nested_and_joined() {
        let names = ["a/b/c/X", "a/b/c/Y", "a/b/d/Z", "Top"].map(str::to_owned);
        let root = Package::new(names.to_vec());
        assert_eq!(root.classes, ["Top"]);
        assert_eq!(root.packages.keys().collect::<Vec<_>>(), ["a.b"]);
        let inner = &root.packages["a.b"];
        assert_eq!(inner.packages["c"].classes, ["a/b/c/X", "a/b/c/Y"]);
        assert_eq!(inner.packages["d"].classes.len(), 1);
    }

    #[test]
    fn a_package_is_opened_with_everything_above_it() {
        let names = ["a/b/c/X", "a/b/c/deep/Y", "a/b/d/Z", "Top"].map(str::to_owned).to_vec();
        let mut tree = LibraryTree::default();
        tree.set_libraries(vec!["jdk".into(), "lib".into()]);
        assert_eq!(tree.reveal(1, "a/b/c"), Some(1), "its classes are needed first");
        assert_eq!(tree.reveal(1, "a/b/c"), None, "and only asked for once");
        tree.set_classes(1, names);
        assert!(tree.open && tree.libraries[1].open && !tree.libraries[0].open);
        assert_eq!(tree.marked.as_deref(), Some("1:a/b/c"));
        let inner = &tree.libraries[1].content.as_ref().unwrap().packages["a.b"];
        assert!(inner.open && inner.packages["c"].open && !inner.packages["d"].open);
        tree.reveal(1, "a");
        assert_eq!(tree.marked.as_deref(), Some("1:a/b"), "the row that has it");
        tree.reveal(1, "no/such");
        assert_eq!(tree.marked, None);
    }
}
