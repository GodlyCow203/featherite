//! The screen for choosing a project, shown when none was given.

use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    thread,
};

use eframe::egui::{self, Align2, FontId, RichText, ScrollArea, Sense, Ui};

use crate::{
    icons::Icon,
    main_menu, theme,
};

const MAX_RECENT: usize = 20;
const BUILD_FILES: [&str; 5] =
    ["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts", "pom.xml"];

pub fn is_project(folder: &Path) -> bool {
    BUILD_FILES.iter().any(|f| folder.join(f).is_file()) || folder.join("src").is_dir()
}

fn recent_file() -> Option<PathBuf> {
    let state = env::var_os("XDG_STATE_HOME").map(PathBuf::from);
    let state = state.or_else(|| Some(env::home_dir()?.join(".local/state")))?;
    Some(state.join("featherite/recent-projects"))
}

fn read_recent(file: &Path) -> Vec<PathBuf> {
    let text = fs::read_to_string(file).unwrap_or_default();
    text.lines().map(PathBuf::from).filter(|p| p.is_dir()).collect()
}

fn write_recent(file: &Path, project: &Path) -> std::io::Result<()> {
    let mut all = read_recent(file);
    all.retain(|p| p != project);
    all.insert(0, project.to_owned());
    all.truncate(MAX_RECENT);
    let lines: Vec<_> = all.iter().map(|p| p.to_string_lossy()).collect();
    fs::create_dir_all(file.parent().unwrap_or(file))?;
    fs::write(file, lines.join("\n"))
}

/// Puts a project at the top of the list for next time.
pub fn remember(project: &Path) {
    if let Some(Err(e)) = recent_file().map(|f| write_recent(&f, project)) {
        featherite_control::log::write("warn", &format!("Can't remember the project: {e}"));
    }
}

/// Java projects up to two folders below the usual places.
fn find_projects(places: &[PathBuf]) -> Vec<PathBuf> {
    let folders = |p: &Path| -> Vec<PathBuf> {
        let entries = fs::read_dir(p).into_iter().flatten().flatten();
        let visible = entries.filter(|e| !e.file_name().to_string_lossy().starts_with('.'));
        visible.filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect()
    };
    let has_build = |p: &Path| BUILD_FILES.iter().any(|f| p.join(f).is_file());
    let mut out = Vec::new();
    for folder in places.iter().flat_map(|p| folders(p)) {
        if has_build(&folder) {
            out.push(folder);
        } else {
            out.extend(folders(&folder).into_iter().filter(|f| has_build(f)));
        }
    }
    out.sort_by_key(|p| p.file_name().unwrap_or_default().to_ascii_lowercase());
    out
}

pub struct Start {
    recent: Vec<PathBuf>,
    found: Vec<PathBuf>,
    searching: Option<Receiver<Vec<PathBuf>>>,
    filter: String,
    path: String,
    problem: Option<String>,
}

impl Start {
    pub fn new(ctx: &egui::Context) -> Self {
        let home = env::home_dir().unwrap_or_default();
        let places = ["Desktop", "IdeaProjects", "Projects", "projects", "dev", "code"];
        let places: Vec<PathBuf> = places.iter().map(|p| home.join(p)).collect();
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = tx.send(find_projects(&places));
            ctx.request_repaint();
        });
        let recent = recent_file().map_or_else(Vec::new, |f| read_recent(&f));
        Self::with(recent, Some(rx))
    }

    fn with(recent: Vec<PathBuf>, searching: Option<Receiver<Vec<PathBuf>>>) -> Self {
        Self {
            recent,
            found: Vec::new(),
            searching,
            filter: String::new(),
            path: String::new(),
            problem: None,
        }
    }

    /// Returns the project that was chosen.
    pub fn show(&mut self, ui: &mut Ui) -> Option<PathBuf> {
        if let Some(found) = self.searching.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.found = found.into_iter().filter(|p| !self.recent.contains(p)).collect();
            self.searching = None;
        }
        let mut chosen = None;
        let area = column(ui.max_rect());
        ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(34.0), Sense::hover());
                Icon::Feather.paint(ui.painter(), rect.center(), 24.0, theme::text());
                ui.label(RichText::new("Open a project").font(theme::strong(22.0)));
            });
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                let width = ui.available_width() - 90.0;
                let field = egui::TextEdit::singleline(&mut self.path)
                    .hint_text("Path of a project folder")
                    .desired_width(width);
                let enter = ui.add(field).lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button("Open").clicked() || enter {
                    match Path::new(self.path.trim()).canonicalize() {
                        Ok(path) if path.is_dir() => chosen = Some(path),
                        Ok(_) => self.problem = Some("That is a file, not a folder.".into()),
                        Err(e) => self.problem = Some(format!("Can't open that folder: {e}")),
                    }
                }
            });
            if let Some(problem) = &self.problem {
                ui.colored_label(theme::error(), problem);
            }
            ui.add_space(8.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("Filter projects")
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(8.0);
            let wanted = self.filter.to_lowercase();
            let fits = |p: &&PathBuf| p.to_string_lossy().to_lowercase().contains(&wanted);
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                for (title, list) in [("Recent", &self.recent), ("Found on this computer", &self.found)] {
                    let list: Vec<_> = list.iter().filter(fits).collect();
                    if list.is_empty() {
                        continue;
                    }
                    ui.add_space(6.0);
                    ui.label(RichText::new(title).color(theme::muted()));
                    for path in list {
                        if row(ui, path) {
                            chosen = Some(path.clone());
                        }
                    }
                }
                if self.searching.is_some() {
                    ui.colored_label(theme::muted(), "Looking for Java projects");
                } else if self.recent.is_empty() && self.found.is_empty() {
                    ui.colored_label(theme::muted(), "No projects found. Enter the path of one above.");
                }
            });
        });
        chosen
    }
}

/// A column of readable width in the middle of the window.
fn column(window: egui::Rect) -> egui::Rect {
    let width = (window.width() - 48.0).min(720.0);
    egui::Rect::from_center_size(window.center(), egui::vec2(width, window.height() - 72.0))
}

fn row(ui: &mut Ui, path: &Path) -> bool {
    let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 44.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, 6.0, theme::raised());
    }
    let left = rect.left_center();
    Icon::SourceFolder.paint(
        ui.painter(),
        left + egui::vec2(20.0, 0.0),
        20.0,
        theme::muted(),
    );
    let text = |y: f32, text: &str, font: FontId, color| {
        ui.painter().text(left + egui::vec2(42.0, y), Align2::LEFT_CENTER, text, font, color);
    };
    text(-8.0, &name, theme::strong(14.0), theme::text());
    text(10.0, &path.to_string_lossy(), FontId::proportional(12.0), theme::muted());
    response.clicked()
}

/// The project button in the toolbar. Returns a project to open in a new window.
pub fn project_menu(ui: &mut Ui, name: &str, current: &Path) -> Option<PathBuf> {
    let mut chosen = None;
    let (badge, _) = ui.allocate_exact_size(egui::Vec2::splat(20.0), Sense::hover());
    ui.painter().rect_filled(badge, 4.0, badge_color(name));
    let letter: String = name.chars().take(1).flat_map(char::to_uppercase).collect();
    let font = theme::strong(12.0);
    ui.painter().text(badge.center(), Align2::CENTER_CENTER, letter, font, theme::editor());
    let text = RichText::new(name);
    main_menu::flat(ui, &format!("Project: {name}"), text, |ui| {
        let recent = recent_file().map_or_else(Vec::new, |f| read_recent(&f));
        let others: Vec<_> = recent.iter().filter(|p| *p != current).collect();
        if others.is_empty() {
            ui.colored_label(theme::muted(), "Other projects appear here after you open them");
        }
        for path in others {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if ui.button(name).on_hover_text(path.to_string_lossy()).clicked() {
                chosen = Some(path.clone());
                ui.close();
            }
        }
    });
    chosen
}

/// Tells projects apart at a glance. The same name always gets the same one.
fn badge_color(name: &str) -> egui::Color32 {
    use featherite_java::syntax::Token;
    const COLORS: [Token; 5] =
        [Token::Keyword, Token::String, Token::Method, Token::Field, Token::Number];
    let sum: usize = name.bytes().map(usize::from).sum();
    theme::token(COLORS[sum % COLORS.len()])
}

#[cfg(test)]
impl Start {
    pub fn with_projects(recent: Vec<PathBuf>, found: Vec<PathBuf>) -> Self {
        Self { found, ..Self::with(recent, None) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let root = env::temp_dir().join(format!("featherite-start-{name}-{}", std::process::id()));
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_list_stays_in_the_middle_of_any_window() {
        for width in [500.0, 1100.0, 2560.0] {
            let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 900.0));
            let column = column(window);
            assert_eq!(column.center(), window.center());
            assert!(column.width() <= 720.0 && window.contains_rect(column));
        }
    }

    #[test]
    fn projects_are_found_two_levels_deep() {
        let t = Temp::new("find");
        for folder in ["plugin", "group/mod", "group/notes", "release", ".hidden"] {
            fs::create_dir_all(t.0.join(folder)).unwrap();
        }
        for file in ["plugin/build.gradle", "group/mod/pom.xml", ".hidden/pom.xml"] {
            fs::write(t.0.join(file), "").unwrap();
        }
        let found = find_projects(&[t.0.clone(), t.0.join("missing")]);
        assert_eq!(found, [t.0.join("group/mod"), t.0.join("plugin")]);
        assert!(!is_project(&t.0.join("release")), "a build folder is not a project");
        assert!(is_project(&t.0.join("plugin")));
    }

    #[test]
    fn recent_projects_are_newest_first_without_repeats() {
        let t = Temp::new("recent");
        let (a, b, list) = (t.0.join("a"), t.0.join("b"), t.0.join("state/recent"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        for p in [&a, &b, &a] {
            write_recent(&list, p).unwrap();
        }
        assert_eq!(read_recent(&list), [a.clone(), b.clone()]);
        fs::remove_dir(&b).unwrap();
        assert_eq!(read_recent(&list), [a], "deleted projects disappear");
    }
}
