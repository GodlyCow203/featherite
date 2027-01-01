//! The main menu, and the flat menus in the toolbar.

use eframe::egui::{self, containers::menu::MenuButton, Button, Response, RichText, Ui};

use crate::{app::name_menu, icons::Icon, keys, theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    NewFile,
    NewProject,
    OpenProject,
    NewBranch,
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
    DeleteLine,
    LineUp,
    LineDown,
    Format,
    TidyImports,
    QuickFix,
    Parameters,
    NextProblem,
    PreviousProblem,
    Structure,
    GoToLine,
    Rename,
    Declaration,
    Usages,
    Back,
    Forward,
    SearchProject,
    Run,
    Rerun,
    Debug,
    Stop,
    AskAi,
    ReloadGradle,
    // Only for the keyboard.
    Suggest,
    NextTab,
    PreviousTab,
    StepOver,
    StepInto,
    StepOut,
    Continue,
    Larger,
    Smaller,
    UsualSize,
}

const MENUS: [(&str, &[(Item, &str)]); 6] = [
    (
        "File",
        &[
            (Item::NewFile, "New file"),
            (Item::NewProject, "New project"),
            (Item::OpenProject, "Open project"),
            (Item::GoToFile, "Go to file"),
            (Item::Save, "Save"),
            (Item::SaveAll, "Save all"),
            (Item::CloseTab, "Close tab"),
            (Item::NewBranch, "New Git branch"),
            (Item::Settings, "Settings"),
            (Item::Plugins, "Plugins"),
        ],
    ),
    (
        "Edit",
        &[
            (Item::Undo, "Undo"),
            (Item::Redo, "Redo"),
            (Item::Find, "Find and replace"),
            (Item::Comment, "Comment or uncomment"),
            (Item::Duplicate, "Duplicate"),
            (Item::DeleteLine, "Delete line"),
            (Item::LineUp, "Move line up"),
            (Item::LineDown, "Move line down"),
            (Item::Rename, "Rename"),
        ],
    ),
    (
        "Navigate",
        &[
            (Item::Declaration, "Go to declaration"),
            (Item::Usages, "Find usages"),
            (Item::Structure, "Structure of the file"),
            (Item::GoToLine, "Go to line"),
            (Item::Back, "Back"),
            (Item::Forward, "Forward"),
            (Item::SearchProject, "Search the project"),
        ],
    ),
    (
        "Code",
        &[
            (Item::Format, "Format code"),
            (Item::TidyImports, "Remove unused imports"),
            (Item::QuickFix, "Fix a problem here"),
            (Item::NextProblem, "Next problem"),
            (Item::PreviousProblem, "Previous problem"),
            (Item::Parameters, "Show parameters"),
        ],
    ),
    (
        "Run",
        &[
            (Item::Run, "Run"),
            (Item::Rerun, "Rerun the last one"),
            (Item::Debug, "Debug"),
            (Item::Stop, "Stop"),
            (Item::ReloadGradle, "Reload Gradle or Maven"),
        ],
    ),
    ("Help", &[(Item::AskAi, "Ask AI")]),
];

pub fn main_menu(ui: &mut Ui) -> Option<Item> {
    let mut chosen = None;
    let button = Button::new(" ").frame_when_inactive(false).min_size(egui::Vec2::splat(30.0));
    let (response, _) = MenuButton::from_button(button).ui(ui, |ui| {
        ui.set_min_width(150.0);
        for (title, items) in MENUS {
            ui.menu_button(title, |ui| {
                ui.set_min_width(230.0);
                for (item, name) in items {
                    let keys = RichText::new(keys::text(*item)).color(theme::muted());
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
            assert!(!keys::name(*item).is_empty(), "{item:?} has no row in the shortcuts");
        }
    }
}
