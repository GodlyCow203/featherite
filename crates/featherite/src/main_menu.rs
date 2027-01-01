//! The main menu, and the flat menus in the toolbar.

use eframe::egui::{self, containers::menu::MenuButton, Button, Response, RichText, Ui};

use crate::{app::name_menu, icons::Icon, theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    NewFile,
    NewProject,
    GoToFile,
    Save,
    SaveAll,
    CloseTab,
    Settings,
    Plugins,
    Undo,
    Redo,
    Find,
    Comment,
    Duplicate,
    Declaration,
    Usages,
    Back,
    SearchProject,
    Run,
    Rerun,
    Debug,
    Stop,
    AskAi,
    ReloadGradle,
}

const MENUS: [(&str, &[(Item, &str, &str)]); 5] = [
    (
        "File",
        &[
            (Item::NewFile, "New file", "Alt+Insert"),
            (Item::NewProject, "New project", ""),
            (Item::GoToFile, "Go to file", "Ctrl+P"),
            (Item::Save, "Save", "Ctrl+S"),
            (Item::SaveAll, "Save all", ""),
            (Item::CloseTab, "Close tab", "Ctrl+W"),
            (Item::Settings, "Settings", "Ctrl+Alt+S"),
            (Item::Plugins, "Plugins", ""),
        ],
    ),
    (
        "Edit",
        &[
            (Item::Undo, "Undo", "Ctrl+Z"),
            (Item::Redo, "Redo", "Ctrl+Shift+Z"),
            (Item::Find, "Find and replace", "Ctrl+F"),
            (Item::Comment, "Comment or uncomment", "Ctrl+/"),
            (Item::Duplicate, "Duplicate", "Ctrl+D"),
        ],
    ),
    (
        "Navigate",
        &[
            (Item::Declaration, "Go to declaration", "Ctrl+B"),
            (Item::Usages, "Find usages", "Alt+F7"),
            (Item::Back, "Back", "Alt+Left"),
            (Item::SearchProject, "Search the project", "Ctrl+Shift+F"),
        ],
    ),
    (
        "Run",
        &[
            (Item::Run, "Run", "Ctrl+R"),
            (Item::Rerun, "Rerun the last one", "Ctrl+Shift+R"),
            (Item::Debug, "Debug", ""),
            (Item::Stop, "Stop", ""),
            (Item::ReloadGradle, "Reload Gradle project", ""),
        ],
    ),
    ("Help", &[(Item::AskAi, "Ask AI", "Ctrl+Shift+A")]),
];

pub fn main_menu(ui: &mut Ui) -> Option<Item> {
    let mut chosen = None;
    let button = Button::new(" ").frame_when_inactive(false).min_size(egui::Vec2::splat(30.0));
    let (response, _) = MenuButton::from_button(button).ui(ui, |ui| {
        ui.set_min_width(150.0);
        for (title, items) in MENUS {
            ui.menu_button(title, |ui| {
                ui.set_min_width(230.0);
                for (item, name, keys) in items {
                    let keys = RichText::new(*keys).color(theme::muted());
                    if ui.add(Button::new(*name).right_text(keys)).clicked() {
                        chosen = Some(*item);
                        ui.close();
                    }
                }
            });
        }
    });
    name_menu(&response, "Main menu".into());
    Icon::Menu.paint(ui.painter(), response.rect.center(), 18.0, theme::muted());
    chosen
}

/// A menu that is plain text until the pointer is over it.
pub fn flat(ui: &mut Ui, name: &str, text: RichText, add: impl FnOnce(&mut Ui)) -> Response {
    // The empty text keeps room for the arrow.
    let button = Button::new(text).right_text("   ").frame_when_inactive(false);
    let (response, _) = MenuButton::from_button(button).ui(ui, |ui| {
        ui.set_min_width(180.0);
        egui::ScrollArea::vertical().max_height(480.0).show(ui, add);
    });
    let at = response.rect.right_center() - egui::vec2(13.0, 0.0);
    Icon::Down.paint(ui.painter(), at, 11.0, theme::muted());
    name_menu(&response, name.to_owned());
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_in_the_menu_twice() {
        let items: Vec<Item> = MENUS.iter().flat_map(|m| m.1).map(|i| i.0).collect();
        for (i, item) in items.iter().enumerate() {
            assert!(!items[..i].contains(item), "{item:?}");
        }
    }
}
