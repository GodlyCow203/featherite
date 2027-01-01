//! Which keys do what. Every action has usual keys, and the user can choose
//! others in the settings.

use std::{cell::RefCell, collections::BTreeMap, fmt};

use eframe::egui::{Event, Key, Modifiers, Ui};

use crate::main_menu::Item;

/// What the user changed: the id of an action and all of its keys.
pub type Changes = BTreeMap<String, Vec<String>>;

type Group = (&'static str, &'static [(Item, &'static str, &'static [&'static str])]);

pub const GROUPS: &[Group] = &[
    ("Find and go", &[
        (Item::GoToFile, "Go to file", &["Ctrl+P"]),
        (Item::SearchProject, "Search the project", &["Ctrl+Shift+F"]),
        (Item::Find, "Find in the file", &["Ctrl+F"]),
        (Item::Declaration, "Go to declaration", &["Ctrl+B", "F12"]),
        (Item::Usages, "Find usages", &["Alt+F7"]),
        (Item::Structure, "Structure of the file", &["Ctrl+F12"]),
        (Item::GoToLine, "Go to line", &["Ctrl+G"]),
        (Item::NextProblem, "Next problem", &["F2"]),
        (Item::PreviousProblem, "Previous problem", &["Shift+F2"]),
        (Item::Back, "Go back", &["Alt+Left"]),
        (Item::Forward, "Go forward", &["Alt+Right"]),
    ]),
    ("Edit", &[
        (Item::Suggest, "Suggestions", &["Ctrl+Space"]),
        (Item::Comment, "Comment or uncomment", &["Ctrl+Slash"]),
        (Item::Duplicate, "Duplicate", &["Ctrl+D"]),
        (Item::DeleteLine, "Delete line", &["Ctrl+Shift+K"]),
        (Item::LineUp, "Move line up", &["Alt+Shift+Up"]),
        (Item::LineDown, "Move line down", &["Alt+Shift+Down"]),
        (Item::Rename, "Rename", &["Shift+F6"]),
        (Item::Format, "Format code", &["Ctrl+Alt+L"]),
        (Item::TidyImports, "Remove unused imports", &["Ctrl+Alt+O"]),
        (Item::QuickFix, "Fix a problem here", &["Alt+Enter"]),
        (Item::Parameters, "Show parameters", &["Ctrl+Shift+Space"]),
        (Item::Undo, "Undo", &["Ctrl+Z"]),
        (Item::Redo, "Redo", &["Ctrl+Shift+Z", "Ctrl+Y"]),
    ]),
    ("Files", &[
        (Item::NewFile, "New file", &["Alt+Insert"]),
        (Item::NewProject, "New project", &["Ctrl+Shift+N"]),
        (Item::OpenProject, "Open project", &["Ctrl+Shift+O"]),
        (Item::Save, "Save", &["Ctrl+S"]),
        (Item::SaveAll, "Save all", &[]),
        (Item::NewBranch, "New Git branch", &[]),
        (Item::CloseTab, "Close tab", &["Ctrl+W"]),
        (Item::NextTab, "Next tab", &["Ctrl+Tab"]),
        (Item::PreviousTab, "Previous tab", &["Ctrl+Shift+Tab"]),
    ]),
    ("Run and debug", &[
        (Item::Run, "Run", &["Ctrl+R"]),
        (Item::Rerun, "Rerun the last one", &["Ctrl+Shift+R"]),
        (Item::Debug, "Debug", &[]),
        (Item::Stop, "Stop", &[]),
        (Item::StepOver, "Step over", &["F8"]),
        (Item::StepInto, "Step into", &["F7"]),
        (Item::StepOut, "Step out", &["Shift+F8"]),
        (Item::Continue, "Continue", &["F9"]),
        (Item::ReloadGradle, "Reload Gradle or Maven", &[]),
    ]),
    ("Window", &[
        (Item::AskAi, "Ask AI", &["Ctrl+Shift+A"]),
        (Item::Settings, "Settings", &["Ctrl+Alt+S"]),
        (Item::Plugins, "Plugins", &[]),
        (Item::Larger, "Larger", &["Ctrl+Plus", "Ctrl+Equals"]),
        (Item::Smaller, "Smaller", &["Ctrl+Minus"]),
        (Item::UsualSize, "Usual size", &["Ctrl+0"]),
    ]),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keys {
    ctrl: bool,
    alt: bool,
    shift: bool,
    key: Key,
}

impl fmt::Display for Keys {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for (on, name) in [(self.ctrl, "Ctrl+"), (self.alt, "Alt+"), (self.shift, "Shift+")] {
            if on {
                f.write_str(name)?;
            }
        }
        // A + or - behind another + is hard to read.
        let sign = self.key.symbol_or_name();
        let clear = sign.len() == 1 && self.key != Key::Plus;
        f.write_str(if clear { sign } else { self.key.name() })
    }
}

impl Keys {
    pub fn new(key: Key, m: Modifiers) -> Self {
        Self { ctrl: m.ctrl || m.command, alt: m.alt, shift: m.shift, key }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut parts: Vec<&str> = text.split('+').map(str::trim).collect();
        let mut keys = Self { ctrl: false, alt: false, shift: false, key: Key::from_name(parts.pop()?)? };
        for part in parts {
            match part {
                "Ctrl" => keys.ctrl = true,
                "Alt" => keys.alt = true,
                "Shift" => keys.shift = true,
                _ => return None,
            }
        }
        Some(keys)
    }

    /// Why these keys can't be used for an action.
    pub fn problem(self) -> Option<&'static str> {
        let function = self.key.name().strip_prefix('F').is_some_and(|n| n.parse::<u8>().is_ok());
        if !self.ctrl && !self.alt && !function {
            return Some("Hold Ctrl or Alt as well, or use a key from F1 to F12.");
        }
        let moves = [Key::ArrowLeft, Key::ArrowRight, Key::Home, Key::End, Key::Backspace, Key::Delete, Key::Insert];
        let text = [Key::A, Key::C, Key::V, Key::X];
        let taken = self.ctrl && !self.alt && (moves.contains(&self.key) || !self.shift && text.contains(&self.key));
        taken.then_some("The editor always uses these keys for text.")
    }

    /// Signs such as / need Shift on some keyboards.
    fn without_needed_shift(self) -> Option<Self> {
        let sign = self.key.symbol_or_name() != self.key.name();
        let arrow = matches!(self.key, Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp);
        (self.shift && sign && !arrow).then_some(Self { shift: false, ..self })
    }
}

thread_local! {
    static CHANGES: RefCell<Changes> = const { RefCell::new(Changes::new()) };
}

/// From now on, these are used.
pub fn set(changes: &Changes) {
    CHANGES.with(|c| c.replace(changes.clone()));
}

pub fn id(item: Item) -> String {
    format!("{item:?}")
}

pub fn all() -> impl Iterator<Item = &'static (Item, &'static str, &'static [&'static str])> {
    GROUPS.iter().flat_map(|g| g.1)
}

pub fn usual(item: Item) -> Vec<Keys> {
    let found = all().find(|a| a.0 == item).map_or(&[][..], |a| a.2);
    found.iter().filter_map(|k| Keys::parse(k)).collect()
}

pub fn name(item: Item) -> &'static str {
    all().find(|a| a.0 == item).map_or("", |a| a.1)
}

pub fn of(changes: &Changes, item: Item) -> Vec<Keys> {
    match changes.get(&id(item)) {
        Some(keys) => keys.iter().filter_map(|k| Keys::parse(k)).collect(),
        None => usual(item),
    }
}

/// The action that has these keys.
pub fn owner(changes: &Changes, keys: Keys) -> Option<Item> {
    all().map(|a| a.0).find(|item| of(changes, *item).contains(&keys))
}

/// Remembers only what differs from the usual keys.
pub fn change(changes: &mut Changes, item: Item, keys: &[Keys]) {
    if keys == usual(item) {
        changes.remove(&id(item));
    } else {
        changes.insert(id(item), keys.iter().map(Keys::to_string).collect());
    }
}

pub fn action(key: Key, modifiers: Modifiers) -> Option<Item> {
    let keys = Keys::new(key, modifiers);
    CHANGES.with_borrow(|c| owner(c, keys).or_else(|| owner(c, keys.without_needed_shift()?)))
}

/// The next action that was asked for with the keyboard, if it is wanted.
/// Nothing else sees its keys then.
pub fn take(ui: &Ui, wanted: impl Fn(Item) -> bool) -> Option<Item> {
    ui.input_mut(|i| {
        let (at, item) = i.events.iter().enumerate().find_map(|(at, event)| match event {
            Event::Key { key, pressed: true, modifiers, .. } => {
                Some((at, action(*key, *modifiers).filter(|item| wanted(*item))?))
            }
            _ => None,
        })?;
        i.events.remove(at);
        // Alt with a letter also types that letter.
        if matches!(i.events.get(at), Some(Event::Text(_))) {
            i.events.remove(at);
        }
        Some(item)
    })
}

/// The first keys of an action for menus. Empty if it has none.
pub fn text(item: Item) -> String {
    CHANGES.with_borrow(|c| of(c, item).first().map(Keys::to_string).unwrap_or_default())
}

/// A name for a button with its keys behind it.
pub fn hint(name: &str, item: Item) -> String {
    let keys = text(item);
    if keys.is_empty() { name.to_owned() } else { format!("{name} ({keys})") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_can_be_written_and_read() {
        for key in Key::ALL {
            for m in [Modifiers::CTRL, Modifiers::ALT | Modifiers::SHIFT, Modifiers::NONE] {
                let keys = Keys::new(*key, m);
                assert_eq!(Keys::parse(&keys.to_string()), Some(keys), "{keys}");
            }
        }
        assert_eq!(Keys::parse("Ctrl+Slash").unwrap().to_string(), "Ctrl+/");
        assert_eq!(Keys::parse("Ctrl+Plus").unwrap().to_string(), "Ctrl+Plus");
        assert_eq!((Keys::parse("Strg+A"), Keys::parse("Ctrl+"), Keys::parse("")), (None, None, None));
    }

    #[test]
    fn the_usual_keys_are_valid_and_used_once() {
        let mut seen: Vec<Keys> = Vec::new();
        for (item, name, keys) in all() {
            assert_eq!(usual(*item).len(), keys.len(), "{name}");
            for keys in usual(*item) {
                assert!(keys.problem().is_none() && !seen.contains(&keys), "{name}: {keys}");
                seen.push(keys);
            }
        }
    }

    #[test]
    fn changed_keys_replace_the_usual_ones() {
        let mut changes = Changes::new();
        let new = Keys::parse("Ctrl+Alt+U").unwrap();
        change(&mut changes, Item::Usages, &[new]);
        set(&changes);
        assert_eq!(action(Key::U, Modifiers::CTRL | Modifiers::ALT), Some(Item::Usages));
        assert_eq!(action(Key::F7, Modifiers::ALT), None);
        assert_eq!(hint("Find", Item::Usages), "Find (Ctrl+Alt+U)");
        change(&mut changes, Item::Usages, &[]);
        set(&changes);
        assert_eq!(hint("Find", Item::Usages), "Find", "an action can have no keys");
        change(&mut changes, Item::Usages, &usual(Item::Usages));
        assert!(changes.is_empty());
        set(&changes);
    }

    #[test]
    fn shift_only_matters_where_it_is_not_needed_for_the_sign() {
        let shift = Modifiers::CTRL | Modifiers::SHIFT;
        assert_eq!(action(Key::Slash, shift), Some(Item::Comment), "as on German keyboards");
        assert_eq!(action(Key::F, shift), Some(Item::SearchProject));
        assert_eq!(action(Key::F, Modifiers::CTRL), Some(Item::Find));
        assert_eq!(action(Key::P, shift), None);
    }

    #[test]
    fn keys_for_typing_stay_free() {
        for bad in ["A", "Shift+A", "Enter", "Ctrl+C", "Ctrl+Left", "Ctrl+Shift+Left", "Ctrl+Backspace"] {
            assert!(Keys::parse(bad).unwrap().problem().is_some(), "{bad}");
        }
        for good in ["F5", "Shift+F6", "Alt+A", "Ctrl+Shift+A", "Alt+Left", "Ctrl+Up"] {
            assert!(Keys::parse(good).unwrap().problem().is_none(), "{good}");
        }
    }
}
