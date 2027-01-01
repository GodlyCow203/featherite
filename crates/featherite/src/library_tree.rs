//! "External Libraries" below the project: the JDK and every jar, down to
//! single classes. The classes of a library are only listed once it is opened.

use std::collections::BTreeMap;

use eframe::egui::Ui;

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

    fn show(&mut self, ui: &mut Ui, depth: usize, active: Option<&str>) -> Option<String> {
        let mut clicked = None;
        for (name, package) in &mut self.packages {
            if row(ui, depth, name, Icon::Folder, Arrow::of(package.open), false).clicked() {
                package.open = !package.open;
            }
            if package.open {
                clicked = package.show(ui, depth + 1, active).or(clicked);
            }
        }
        for class in &self.classes {
            let name = class.rsplit('/').next().unwrap_or(class);
            let selected = active == Some(class);
            if row(ui, depth, name, Icon::Class, Arrow::None, selected).clicked() {
                clicked = Some(class.clone());
            }
        }
        clicked
    }
}

impl LibraryTree {
    pub fn set_libraries(&mut self, names: Vec<String>) {
        let library = |name| Library { name, open: false, content: None, asked: false };
        self.libraries = names.into_iter().map(library).collect();
    }

    pub fn set_classes(&mut self, index: usize, classes: Vec<String>) {
        if let Some(library) = self.libraries.get_mut(index) {
            library.content = Some(Package::new(classes));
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
        for (i, library) in self.libraries.iter_mut().enumerate() {
            let arrow = Arrow::of(library.open);
            if row(ui, 1, &library.name, Icon::Library, arrow, false).clicked() {
                library.open = !library.open;
                if !std::mem::replace(&mut library.asked, true) {
                    action = Some(Action::List(i));
                }
            }
            if let Some(content) = library.content.as_mut().filter(|_| library.open) {
                action = content.show(ui, 2, active).map(Action::Open).or(action);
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
}
