//! The screen for choosing a project, shown when none was given.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::{self, Receiver},
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

use eframe::egui::{self, Align2, FontId, RichText, ScrollArea, Sense, Ui};

use crate::{
    icons::{self, Icon},
    keys,
    main_menu::{self, Item},
    theme,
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

/// A project in the list, and when it was last opened in seconds since 1970.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Recent {
    path: PathBuf,
    opened: Option<u64>,
}

/// One project per line, with the time behind a tab.
fn read_recent(file: &Path) -> Vec<Recent> {
    let text = fs::read_to_string(file).unwrap_or_default();
    let entry = |line: &str| {
        let (path, time) = line.split_once('\t').unwrap_or((line, ""));
        Recent { path: path.into(), opened: time.parse().ok() }
    };
    text.lines().map(entry).filter(|r| r.path.is_dir()).collect()
}

fn write_all(file: &Path, all: &[Recent]) -> std::io::Result<()> {
    let line = |r: &Recent| {
        let time = r.opened.map_or_else(String::new, |t| format!("\t{t}"));
        format!("{}{time}", r.path.display())
    };
    fs::create_dir_all(file.parent().unwrap_or(file))?;
    fs::write(file, all.iter().map(line).collect::<Vec<_>>().join("\n"))
}

fn write_recent(file: &Path, project: &Path) -> std::io::Result<()> {
    let mut all = read_recent(file);
    all.retain(|r| r.path != project);
    all.insert(0, Recent { path: project.to_owned(), opened: Some(now()) });
    all.truncate(MAX_RECENT);
    write_all(file, &all)
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The project that was open last.
pub fn last() -> Option<PathBuf> {
    read_recent(&recent_file()?).into_iter().next().map(|r| r.path)
}

/// Puts a project at the top of the list for next time.
pub fn remember(project: &Path) {
    if let Some(Err(e)) = recent_file().map(|f| write_recent(&f, project)) {
        featherite_control::log::write("warn", &format!("Can't remember the project: {e}"));
    }
}

fn ago(opened: u64, now: u64) -> String {
    let count = |n: u64, word: &str| {
        if n == 1 { format!("1 {word} ago") } else { format!("{n} {word}s ago") }
    };
    match now.saturating_sub(opened) {
        s if s < 60 => "just now".into(),
        s if s < 3_600 => count(s / 60, "minute"),
        s if s < 86_400 => count(s / 3_600, "hour"),
        s => count(s / 86_400, "day"),
    }
}

fn build_tool(project: &Path) -> &'static str {
    let has = |names: &[&str]| names.iter().any(|f| project.join(f).is_file());
    if has(&BUILD_FILES[..4]) {
        "Gradle"
    } else if has(&["pom.xml"]) {
        "Maven"
    } else {
        "Java"
    }
}

/// Asks for a folder with the dialog of the desktop. None if it was cancelled.
fn pick_folder() -> Result<Option<PathBuf>, String> {
    let tools: [(&str, &[&str]); 2] = [
        ("zenity", &["--file-selection", "--directory", "--title=Open a project"]),
        ("kdialog", &["--getexistingdirectory"]),
    ];
    for (tool, args) in tools {
        if let Ok(output) = Command::new(tool).args(args).output() {
            let path = String::from_utf8_lossy(&output.stdout).trim_end().to_owned();
            return Ok((output.status.success() && !path.is_empty()).then(|| path.into()));
        }
    }
    Err("There is no program for choosing folders (zenity or kdialog). Enter the path instead.".into())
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

pub enum Action {
    None,
    Open(PathBuf),
    Settings,
    Plugins,
    New,
}

pub struct Start {
    recent: Vec<Recent>,
    found: Vec<PathBuf>,
    searching: Option<Receiver<Vec<PathBuf>>>,
    picking: Option<Receiver<Result<Option<PathBuf>, String>>>,
    filter: String,
    focus: bool,
    problem: Option<String>,
}

enum Click {
    Open,
    Remove,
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

    fn with(recent: Vec<Recent>, searching: Option<Receiver<Vec<PathBuf>>>) -> Self {
        Self {
            recent,
            found: Vec::new(),
            searching,
            picking: None,
            filter: String::new(),
            focus: true,
            problem: None,
        }
    }

    fn pick(&mut self, ctx: &egui::Context) {
        self.picking = Some(ask_for_folder(ctx));
        self.problem = None;
    }

    /// What was typed, if it is the path of a folder.
    fn typed_folder(&self) -> Option<PathBuf> {
        let text = self.filter.trim();
        let path = match text.strip_prefix("~/") {
            Some(rest) => env::home_dir()?.join(rest),
            None if text.starts_with('/') => PathBuf::from(text),
            None => return None,
        };
        path.canonicalize().ok().filter(|p| p.is_dir())
    }

    pub fn show(&mut self, ui: &mut Ui) -> Action {
        let mut action = Action::None;
        if let Some(found) = self.searching.as_ref().and_then(|rx| rx.try_recv().ok()) {
            let known = |p: &PathBuf| self.recent.iter().any(|r| r.path == *p);
            self.found = found.into_iter().filter(|p| !known(p)).collect();
            self.searching = None;
        }
        if let Some(picked) = self.picking.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.picking = None;
            match picked {
                Ok(Some(path)) => action = Action::Open(path),
                Ok(None) => {}
                Err(e) => self.problem = Some(e),
            }
        }
        let area = column(ui.max_rect());
        ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
            self.head(ui, &mut action);
            ui.add_space(10.0);
            let typed = self.typed_folder();
            let wanted = self.filter.trim().to_lowercase();
            let fits = |p: &Path| wanted.is_empty() || p.to_string_lossy().to_lowercase().contains(&wanted);
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            let mut first: Option<PathBuf> = None;
            let mut remove = None;
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if let Some(path) = &typed {
                    title(ui, "This folder");
                    first.get_or_insert_with(|| path.clone());
                    if let Some(Click::Open) = row(ui, path, None, false) {
                        action = Action::Open(path.clone());
                    }
                }
                let recent: Vec<&Recent> = self.recent.iter().filter(|r| fits(&r.path)).collect();
                if !recent.is_empty() {
                    title(ui, "Recent");
                }
                for r in &recent {
                    first.get_or_insert_with(|| r.path.clone());
                    match row(ui, &r.path, r.opened, true) {
                        Some(Click::Open) => action = Action::Open(r.path.clone()),
                        Some(Click::Remove) => remove = Some(r.path.clone()),
                        None => {}
                    }
                }
                let found: Vec<&PathBuf> = self.found.iter().filter(|p| fits(p)).collect();
                if !found.is_empty() {
                    title(ui, "Found on this computer");
                }
                for path in &found {
                    first.get_or_insert_with(|| (*path).clone());
                    if let Some(Click::Open) = row(ui, path, None, false) {
                        action = Action::Open((*path).clone());
                    }
                }
                if self.searching.is_some() {
                    ui.colored_label(theme::muted(), "Looking for Java projects");
                } else if first.is_none() {
                    let text = if wanted.is_empty() {
                        "No projects yet. Choose a folder with the button above."
                    } else {
                        "No project has this in its path."
                    };
                    ui.colored_label(theme::muted(), text);
                }
            });
            if let Some(path) = first.filter(|_| enter && matches!(action, Action::None)) {
                action = Action::Open(path);
            }
            if let Some(path) = remove {
                self.forget(&path);
            }
        });
        action
    }

    /// Takes a project out of the list. Its files stay where they are.
    fn forget(&mut self, path: &Path) {
        self.recent.retain(|r| r.path != path);
        self.focus = true;
        if cfg!(test) {
            return;
        }
        if let Some(Err(e)) = recent_file().map(|f| write_all(&f, &self.recent)) {
            self.problem = Some(format!("Can't save the list: {e}"));
        }
    }

    fn head(&mut self, ui: &mut Ui, action: &mut Action) {
        let size = egui::vec2(ui.available_width(), 34.0);
        ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Center), |ui| {
            let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(28.0), Sense::hover());
            crate::logo::paint(ui.painter(), rect.center(), 30.0);
            ui.label(RichText::new("Featherite").font(theme::strong(20.0)));
            ui.colored_label(theme::muted(), env!("CARGO_PKG_VERSION"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icons::button(ui, Icon::Settings, "Settings", false, theme::muted()).clicked() {
                    *action = Action::Settings;
                }
                if icons::button(ui, Icon::Plugin, "Plugins", false, theme::muted()).clicked() {
                    *action = Action::Plugins;
                }
                let new = egui::Button::new("New project").min_size(egui::vec2(0.0, 28.0));
                if ui.add(new).clicked() {
                    *action = Action::New;
                }
                let button = egui::Button::new("Open folder").min_size(egui::vec2(0.0, 28.0));
                if ui.add_enabled(self.picking.is_none(), button).clicked() {
                    self.pick(ui.ctx());
                }
            });
        });
        ui.add_space(12.0);
        let field = egui::TextEdit::singleline(&mut self.filter)
            .hint_text("Search projects, or enter the path of a folder")
            .margin(egui::Margin::symmetric(10, 7))
            .desired_width(f32::INFINITY);
        let field = ui.add(field);
        if std::mem::take(&mut self.focus) {
            field.request_focus();
        }
        if let Some(problem) = &self.problem {
            ui.colored_label(theme::error(), problem);
        }
    }
}

fn title(ui: &mut Ui, text: &str) {
    ui.add_space(10.0);
    ui.label(RichText::new(text).color(theme::muted()));
    ui.add_space(4.0);
}

/// A column of readable width in the middle of the window.
fn column(window: egui::Rect) -> egui::Rect {
    let width = (window.width() - 48.0).min(820.0);
    egui::Rect::from_center_size(window.center(), egui::vec2(width, window.height() - 72.0))
}

fn badge(ui: &Ui, rect: egui::Rect, name: &str) {
    ui.painter().rect_filled(rect, 5.0, badge_color(name));
    let letter: String = name.chars().take(1).flat_map(char::to_uppercase).collect();
    let font = theme::strong(rect.height() * 0.58);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, letter, font, theme::editor());
}

fn row(ui: &mut Ui, path: &Path, opened: Option<u64>, removable: bool) -> Option<Click> {
    let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 50.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    let spot = egui::Rect::from_center_size(
        rect.right_center() - egui::vec2(22.0, 0.0),
        egui::Vec2::splat(24.0),
    );
    let cross = removable.then(|| {
        let cross = ui.interact(spot, response.id.with("remove"), Sense::click());
        cross.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Remove {name} from the list"))
        });
        cross
    });
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let over_cross = cross.as_ref().is_some_and(egui::Response::hovered);
    let over = response.hovered() || over_cross;
    if over || response.has_focus() {
        ui.painter().rect_filled(rect, 6.0, theme::hover());
    }
    let left = rect.left_center();
    let tile = egui::Rect::from_center_size(left + egui::vec2(28.0, 0.0), egui::Vec2::splat(30.0));
    badge(ui, tile, &name);
    let text = |at: egui::Pos2, align, text: &str, font: FontId, color| {
        ui.painter().text(at, align, text, font, color)
    };
    let small = FontId::proportional(12.0);
    let place = short(path);
    text(left + egui::vec2(56.0, -9.0), Align2::LEFT_CENTER, &name, FontId::proportional(14.0), theme::text());
    text(left + egui::vec2(56.0, 10.0), Align2::LEFT_CENTER, &place, small.clone(), theme::muted());
    let right = rect.right_center() - egui::vec2(if removable { 44.0 } else { 14.0 }, 0.0);
    let when = opened.map(|t| ago(t, now()));
    let y = if when.is_some() { -9.0 } else { 0.0 };
    text(right + egui::vec2(0.0, y), Align2::RIGHT_CENTER, build_tool(path), small.clone(), theme::muted());
    if let Some(when) = when {
        text(right + egui::vec2(0.0, 10.0), Align2::RIGHT_CENTER, &when, small, theme::muted());
    }
    if let Some(cross) = cross {
        if over {
            if over_cross {
                ui.painter().rect_filled(spot, 4.0, theme::raised());
            }
            Icon::Close.paint(ui.painter(), spot.center(), 13.0, theme::muted());
        }
        if cross.on_hover_text("Remove from the list. The files stay").clicked() {
            return Some(Click::Remove);
        }
    }
    response.clicked().then_some(Click::Open)
}

/// What was picked in the menu of projects.
pub enum Chosen {
    Here(PathBuf),
    NewWindow(PathBuf),
    New,
    Open,
}

/// Asks for a folder without blocking the window.
pub fn ask_for_folder(ctx: &egui::Context) -> Receiver<Result<Option<PathBuf>, String>> {
    let (tx, rx) = mpsc::channel();
    let ctx = ctx.clone();
    thread::spawn(move || {
        let _ = tx.send(pick_folder());
        ctx.request_repaint();
    });
    rx
}

fn recent_projects() -> Vec<Recent> {
    if cfg!(test) {
        // The same for everybody.
        let project = |name: &str, age| Recent { path: format!("/home/you/plugins/{name}").into(), opened: Some(now() - age) };
        return vec![project("Homes", 300), project("Warps", 90_000)];
    }
    recent_file().map_or_else(Vec::new, |f| read_recent(&f))
}

/// The name of the project, with a menu to switch to another one.
pub fn project_menu(ui: &mut Ui, name: &str, current: &Path) -> Option<Chosen> {
    const WIDTH: f32 = 380.0;
    let mut chosen = None;
    let (badge, _) = ui.allocate_exact_size(egui::Vec2::splat(20.0), Sense::hover());
    self::badge(ui, badge, name);
    main_menu::flat(ui, &format!("Project: {name}"), RichText::new(name), |ui| {
        ui.set_width(WIDTH);
        ui.spacing_mut().item_spacing.y = 1.0;
        for (icon, item, what) in [(Icon::Plus, Item::NewProject, Chosen::New), (Icon::OpenFolder, Item::OpenProject, Chosen::Open)] {
            let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), Sense::click());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, keys::name(item)));
            ui.painter().rect_filled(rect, 5.0, theme::fade(ui, &response));
            let left = rect.left_center();
            icon.paint(ui.painter(), left + egui::vec2(20.0, 0.0), 16.0, theme::muted());
            let font = FontId::proportional(13.0);
            ui.painter().text(left + egui::vec2(42.0, 0.0), Align2::LEFT_CENTER, keys::name(item), font.clone(), theme::text());
            let right = rect.right_center() - egui::vec2(10.0, 0.0);
            ui.painter().text(right, Align2::RIGHT_CENTER, keys::text(item), font, theme::muted());
            if response.clicked() {
                chosen = Some(what);
                ui.close();
            }
        }
        ui.separator();
        ui.label(RichText::new("Recent projects").small().color(theme::muted()));
        ui.add_space(2.0);
        let recent = recent_projects();
        let others: Vec<&Recent> = recent.iter().filter(|r| r.path != current).collect();
        if others.is_empty() {
            ui.colored_label(theme::muted(), "Projects appear here after you open them.");
        }
        for project in others {
            if let Some(new) = switch_row(ui, project) {
                chosen = Some(new);
                ui.close();
            }
        }
    });
    chosen
}

fn switch_row(ui: &mut Ui, project: &Recent) -> Option<Chosen> {
    let path = &project.path;
    let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 42.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Switch to {name}")));
    let spot = egui::Rect::from_center_size(rect.right_center() - egui::vec2(20.0, 0.0), egui::Vec2::splat(26.0));
    let window = ui.interact(spot, response.id.with("window"), Sense::click());
    window.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Open {name} in a new window")));
    let over = response.hovered() || window.hovered();
    ui.painter().rect_filled(rect, 5.0, if over { theme::hover() } else { egui::Color32::TRANSPARENT });
    let left = rect.left_center();
    badge(ui, egui::Rect::from_center_size(left + egui::vec2(22.0, 0.0), egui::Vec2::splat(24.0)), &name);
    let small = FontId::proportional(11.5);
    let when = project.opened.map(|t| ago(t, now())).unwrap_or_default();
    // The button takes the place of the time.
    if over {
        if window.hovered() {
            ui.painter().rect_filled(spot, 4.0, theme::raised());
        }
        Icon::NewWindow.paint(ui.painter(), spot.center(), 15.0, theme::muted());
    } else {
        let at = rect.right_center() - egui::vec2(10.0, 0.0);
        ui.painter().text(at, Align2::RIGHT_CENTER, when, small.clone(), theme::muted());
    }
    let limit = egui::Rect::from_min_max(rect.min, egui::pos2(rect.right() - 92.0, rect.bottom()));
    let painter = ui.painter().with_clip_rect(limit.intersect(ui.clip_rect()));
    painter.text(left + egui::vec2(42.0, -8.0), Align2::LEFT_CENTER, &name, FontId::proportional(13.5), theme::text());
    painter.text(left + egui::vec2(42.0, 9.0), Align2::LEFT_CENTER, short(path), small, theme::muted());
    if window.on_hover_text("Open in a new window").clicked() {
        return Some(Chosen::NewWindow(path.clone()));
    }
    response.clicked().then(|| Chosen::Here(path.clone()))
}

/// The path with ~ for the home folder.
fn short(path: &Path) -> String {
    let home = env::home_dir().unwrap_or_default();
    match path.strip_prefix(&home) {
        Ok(short) => format!("~/{}", short.display()),
        Err(_) => path.display().to_string(),
    }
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
        let recent = recent.into_iter().map(|path| Recent { path, opened: None }).collect();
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
            assert!(column.width() <= 820.0 && window.contains_rect(column));
        }
    }

    #[test]
    fn times_are_easy_to_read() {
        assert_eq!(ago(100, 130), "just now");
        assert_eq!(ago(0, 60), "1 minute ago");
        assert_eq!(ago(0, 7_300), "2 hours ago");
        assert_eq!(ago(0, 90_000), "1 day ago");
        assert_eq!(ago(50, 0), "just now", "a clock that was set back");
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
        let paths = || read_recent(&list).into_iter().map(|r| r.path).collect::<Vec<_>>();
        assert_eq!(paths(), [a.clone(), b.clone()]);
        assert!(read_recent(&list)[0].opened.is_some());
        fs::remove_dir(&b).unwrap();
        assert_eq!(paths(), [a.clone()], "deleted projects disappear");
        fs::write(&list, a.to_string_lossy().as_bytes()).unwrap();
        assert_eq!(read_recent(&list), [Recent { path: a, opened: None }], "the first format had no times");
    }
}
