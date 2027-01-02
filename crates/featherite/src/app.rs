use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
};

use eframe::egui::{self, CentralPanel, Frame, Key, Margin, Panel, RichText, ScrollArea, Ui};

use featherite_control::Server;
use featherite_ai::Attached;
use featherite_debug::Step;

use featherite_java::signature::SignatureHelp;
use crate::{
    assistant_panel::{self, AssistantPanel, Setup, Wish},
    changes_panel::ChangesPanel,
    commands::{self, Access},
    compile_check::{self, CompileCheck},
    debug::{self, Breakpoints, Session},
    dock::{self, Dock},
    document::{Document, LibraryClass},
    editor,
    engine::{Engine, Reply},
    find_bar::FindBar,
    git::{Git, News},
    gradle_panel::{self, GradlePanel},
    icons::{self, Icon},
    inspection,
    keys,
    main_menu::{self, Item},
    marketplace::Marketplace,
    file_copy,
    new_file::{self, Delete, NewFile},
    new_project::{self, NewProject},
    plugins::{self, GradleAddition, Store, Values},
    libraries::Libraries,
    library_tree::{self, LibraryTree},
    helpers::{self, Fixes},
    palette::{Action, Palette, Symbol},
    session,
    popup::{self, Popup},
    branches,
    hint::Hint,
    notice::{self, Notices},
    picture::{self, Answer, Picture, Refused},
    preview,
    rename,
    project_tree::{self, icon_of, Kinds, Node},
    runner::Runner,
    settings::Settings,
    settings_window::SettingsWindow,
    search_box::SearchBox,
    start::{self, Chosen},
    terminal::Terminal,
    usages::Usages,
    theme,
};

/// What the panel on the left shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Left {
    Files,
    Changes,
}

enum Pending {
    CloseTab(usize),
    Quit,
    /// Another project is waiting.
    Switch(PathBuf),
}

pub struct App {
    pub(crate) root: Node,
    pub(crate) docs: Vec<Document>,
    pub(crate) active: usize,
    focus_editor: bool,
    /// The same for the next frame. A clicked button takes the focus only
    /// then, so asking at once would be too early.
    focus_editor_next: bool,
    pending: Option<Pending>,
    quitting: bool,
    pub(crate) message: Option<String>,
    find: FindBar,
    pub(crate) palette: Option<Palette>,
    search: SearchBox,
    /// The open panel at the bottom.
    dock: Option<Dock>,
    /// Set with the first frame.
    pub(crate) ctx: Option<egui::Context>,
    /// Started with the first frame.
    pub(crate) runner: Option<Runner>,
    console_input: String,
    /// Started when its panel is opened for the first time.
    pub(crate) terminal: Option<Terminal>,
    terminal_problem: Option<String>,
    pub(crate) usages: Option<Usages>,
    focus_terminal: bool,
    /// A file or folder that was copied in the project tree.
    copied: Option<PathBuf>,
    pub(crate) settings: Settings,
    settings_window: Option<SettingsWindow>,
    pub(crate) plugins: Store,
    marketplace: Option<Marketplace>,
    new_file: Option<NewFile>,
    new_project: Option<NewProject>,
    delete: Option<Delete>,
    pub(crate) rename: Option<rename::Dialog>,
    /// The last rename and what was said about it, to take it back.
    renamed: Option<(rename::Plan, String)>,
    notices: Notices,
    /// The message that was last shown in the corner.
    noticed: Option<String>,
    hint: Option<Hint>,
    refused: Option<Refused>,
    branching: bool,
    /// In the last frame.
    had_dialog: bool,
    new_branch: Option<branches::Dialog>,
    /// Opened files, the last one first.
    recent: Vec<PathBuf>,
    /// The tab that was active in the last frame.
    followed: Option<PathBuf>,
    last_shift: Option<f64>,
    fixes: Option<Fixes>,
    wants_parameters: bool,
    /// Where they were asked for, and the answer.
    parameters: Option<(PathBuf, usize, Option<SignatureHelp>)>,
    remembered: Option<session::Session>,
    pub(crate) rename_result: Option<Result<String, String>>,
    wants_rename_undone: bool,
    /// Internal names of the project's own classes, once they are known.
    classes: Option<Arc<HashSet<String>>>,
    pub(crate) breakpoints: Breakpoints,
    /// What the running debugger was told last.
    sent_breakpoints: Breakpoints,
    pub(crate) debug: Option<Session>,
    /// Values that an AI waits for.
    pub(crate) waiting: Vec<commands::Waiting>,
    /// What an AI asked about a name, and the answer.
    pub(crate) described: Option<((PathBuf, u64, usize), Option<crate::engine::Info>)>,
    wants_suggestions: bool,
    compiler: CompileCheck,
    libraries: Libraries,
    library_tree: LibraryTree,
    /// A folder that somebody asked for, marked instead of the open file.
    marked_folder: Option<PathBuf>,
    follow_mark: bool,
    kinds: Kinds,
    /// Stays empty. Used until the project is loaded.
    no_kinds: Kinds,
    project_search: crate::project_search::ProjectSearch,
    /// Simple name of the library class that is being looked up.
    decompiling: Option<String>,
    /// The decompiler is being downloaded.
    installing: bool,
    /// Started with the first frame.
    pub(crate) engine: Option<Engine>,
    /// Since when Gradle reads the project.
    gradle_running: Option<std::time::Instant>,
    /// Why the project could not be loaded. Stays until the next try.
    gradle_error: Option<String>,
    /// Before the size was changed with the keyboard.
    usual_zoom: Option<f32>,
    /// Another project to show in this window. The shell takes it.
    pub switch_to: Option<PathBuf>,
    /// The dialog for choosing a folder is open.
    picking: Option<std::sync::mpsc::Receiver<Result<Option<PathBuf>, String>>>,
    /// None in projects without Gradle.
    pub(crate) gradle: Option<GradlePanel>,
    popup: Option<Popup>,
    /// Lets an AI use the IDE. None if that is not wanted or not possible.
    control: Option<Server>,
    pub(crate) access: Access,
    pub(crate) assistant: AssistantPanel,
    /// None outside of a repository.
    pub(crate) git: Option<Git>,
    changes: ChangesPanel,
    left: Option<Left>,
    /// Places to return to with Alt+Left.
    visited: Vec<(PathBuf, usize)>,
    /// Places that were left by going back.
    ahead: Vec<(PathBuf, usize)>,
    /// Where the cursor was in the last frame.
    last_place: Option<(PathBuf, usize)>,
    /// Going back or forward is no new step.
    travelling: bool,
    /// What was moved to the trash, the message about it, and the files of
    /// it that were open.
    trashed: Vec<(PathBuf, String, Vec<PathBuf>)>,
    /// The list of problems below the file.
    show_findings: bool,
    last_edit: std::time::Instant,
}

/// `a/b/C` for a file `.../src/main/java/a/b/C.java`.
fn class_name(path: &Path) -> Option<String> {
    let path = path.with_extension("");
    let text = path.to_str()?;
    text.rsplit_once("/java/").map(|(_, name)| name.to_owned())
}

/// Menus have no name of their own for screen readers.
/// A wide row with its keys at the right end.
fn line_button(ui: &mut Ui, name: &str, keys: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    ui.painter().rect_filled(rect, 5.0, theme::fade(ui, &response));
    let font = egui::FontId::proportional(13.0);
    let at = rect.left_center() + egui::vec2(10.0, 0.0);
    ui.painter().text(at, egui::Align2::LEFT_CENTER, name, font.clone(), theme::text());
    let at = rect.right_center() - egui::vec2(10.0, 0.0);
    ui.painter().text(at, egui::Align2::RIGHT_CENTER, keys, font, theme::muted());
    response.clicked()
}

/// What the menu of a tab can do.
#[derive(Clone, Copy)]
enum TabAction {
    Close,
    CloseOthers,
    CloseAll,
    CopyPath,
    ShowInTree,
    Rename,
    Ask,
}

/// After `new`, the classes that fit are worth a look.
fn after_new(text: &ropey::Rope, at: usize) -> bool {
    let before: String = text.slice(at.saturating_sub(5)..at).chars().collect();
    before.strip_suffix("new ").is_some_and(|b| !b.ends_with(char::is_alphanumeric))
}

pub fn name_menu(menu: &egui::Response, name: String) {
    menu.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, &name));
}

impl App {
    pub fn new(root: PathBuf, files: &[PathBuf], libraries: Libraries) -> Self {
        let gradle = crate::libraries::tool(&root).map(|_| GradlePanel::new(&root));
        let mut app = Self {
            gradle,
            root: Node::root(root),
            docs: Vec::new(),
            active: 0,
            focus_editor: false,
            focus_editor_next: false,
            pending: None,
            quitting: false,
            message: None,
            find: FindBar::default(),
            palette: None,
            search: SearchBox::default(),
            dock: None,
            ctx: None,
            runner: None,
            console_input: String::new(),
            terminal: None,
            terminal_problem: None,
            usages: None,
            focus_terminal: false,
            copied: None,
            settings: Settings::default(),
            settings_window: None,
            plugins: Store::at(PathBuf::new()),
            marketplace: None,
            new_file: None,
            new_project: None,
            delete: None,
            rename: None,
            renamed: None,
            notices: Notices::default(),
            noticed: None,
            hint: None,
            refused: None,
            branching: false,
            had_dialog: false,
            new_branch: None,
            recent: Vec::new(),
            followed: None,
            last_shift: None,
            fixes: None,
            wants_parameters: false,
            parameters: None,
            remembered: None,
            rename_result: None,
            wants_rename_undone: false,
            classes: None,
            breakpoints: Breakpoints::new(),
            sent_breakpoints: Breakpoints::new(),
            debug: None,
            waiting: Vec::new(),
            described: None,
            wants_suggestions: false,
            compiler: CompileCheck::default(),
            libraries,
            library_tree: LibraryTree::default(),
            marked_folder: None,
            follow_mark: false,
            kinds: Kinds::new(),
            no_kinds: Kinds::new(),
            project_search: Default::default(),
            installing: false,
            decompiling: None,
            engine: None,
            gradle_running: None,
            gradle_error: None,
            usual_zoom: None,
            switch_to: None,
            picking: None,
            popup: None,
            control: None,
            access: Access::default(),
            assistant: AssistantPanel::default(),
            git: None,
            changes: ChangesPanel::default(),
            left: Some(Left::Files),
            visited: Vec::new(),
            ahead: Vec::new(),
            last_place: None,
            travelling: false,
            trashed: Vec::new(),
            show_findings: false,
            last_edit: std::time::Instant::now(),
        };
        for file in files {
            app.open(file);
        }
        app
    }

    pub(crate) fn open(&mut self, path: &Path) {
        if let Some(i) = self.docs.iter().position(|d| d.path == path) {
            self.active = i;
        } else if picture::is_picture(path) && path.is_file() {
            match Picture::open(path) {
                Ok(picture) => {
                    self.docs.push(Document::picture(path, picture));
                    self.active = self.docs.len() - 1;
                }
                Err(e) => return self.refuse(Refused::new(path, e)),
            }
        } else if let (true, Some(engine)) = (path.extension().is_some_and(|e| e == "class"), &self.engine) {
            return engine.open_class_file(path);
        } else if let Some(preview) = preview::read(path) {
            self.docs.push(Document::preview(path, preview));
            self.active = self.docs.len() - 1;
        } else if let Some(refused) = Refused::check(path) {
            return self.refuse(refused);
        } else {
            match Document::open(path) {
                Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                    return self.refuse(Refused::new(path, "It is not a text file in UTF-8.".into()));
                }
                Ok(mut doc) => {
                    doc.set_rules(self.plugins.schema(&doc.title()).cloned(), self.classes.clone());
                    self.docs.push(doc);
                    self.active = self.docs.len() - 1;
                }
                Err(e) => {
                    self.message = Some(format!("Can't open {}: {e}", path.display()));
                    return;
                }
            }
        }
        self.message = None;
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_owned());
        self.focus_editor = true;
    }

    fn refuse(&mut self, refused: Refused) {
        // An AI reads the message. It needs no second place on the screen.
        self.message = Some(refused.message());
        self.noticed.clone_from(&self.message);
        self.refused = Some(refused);
    }

    pub fn use_git(&mut self, ctx: &egui::Context) {
        let ctx = ctx.clone();
        self.git = Git::start(&self.root.path, move || ctx.request_repaint());
    }

    /// Saves everything first, as Git replaces files on the disk.
    fn change_branch(
        &mut self,
        name: String,
        work: impl FnOnce(&featherite_git::Repo) -> Result<(), String> + Send + 'static,
    ) {
        for i in 0..self.docs.len() {
            if self.docs[i].buffer.is_modified() && !self.save_quietly(i) {
                self.message = Some(format!("Can't switch before {} is saved", self.docs[i].title()));
                return;
            }
        }
        let Some(git) = &mut self.git else { return };
        self.branching = true;
        git.act(move |repo| match work(repo) {
            Ok(()) => Ok(format!("Now on branch {name}")),
            Err(e) => Err(format!("Can't switch to {name}: {e}")),
        });
    }

    /// Files on the disk were replaced.
    fn reload_files(&mut self) {
        for i in (0..self.docs.len()).rev() {
            let doc = &mut self.docs[i];
            if doc.library.is_some() || doc.buffer.is_modified() {
                continue;
            }
            if !doc.path.exists() {
                self.close(i);
            } else if let Some(picture) = &mut doc.picture {
                picture.refresh(&doc.path);
            } else if doc.changed_on_disk() {
                let _ = doc.reload();
            }
        }
        self.root.refresh();
        self.kinds.retain(|path, _| path.exists());
        if let Some(engine) = &self.engine {
            engine.read_again();
        }
    }

    fn poll_git(&mut self, ui: &Ui) {
        let Some(git) = &mut self.git else { return };
        let mut switched = false;
        while let Some(news) = git.poll() {
            match news {
                News::Base(path, text) => {
                    if let Some(doc) = self.docs.iter_mut().find(|d| d.path == path) {
                        doc.set_base(text);
                    }
                }
                News::Changed => {
                    self.docs.iter_mut().for_each(Document::forget_base);
                    if self.branching && !git.is_busy() {
                        self.branching = false;
                        switched = true;
                        self.message = git.message.take().map(|m| m.unwrap_or_else(|e| e));
                    }
                }
            }
        }
        if switched {
            self.reload_files();
        }
        let Some(git) = &mut self.git else { return };
        for doc in &mut self.docs {
            if doc.needs_base() {
                git.ask_base(&doc.path);
            }
        }
        // Something else may have changed files while the window was away.
        let back = |e: &egui::Event| matches!(e, egui::Event::WindowFocused(true));
        if ui.input(|i| i.events.iter().any(back)) {
            git.refresh();
        }
    }

    /// Opens the connection that AIs use to control this window.
    pub fn accept_ai(&mut self, ctx: &egui::Context) {
        let ctx = ctx.clone();
        let wake = move || ctx.request_repaint();
        match Server::start(&self.root.path, commands::specs(), wake) {
            Ok(server) => self.control = Some(server),
            Err(e) => {
                featherite_control::log::write("warn", &format!("AI control is off: {e}"));
                self.message = Some(format!("AI can't connect to this window: {e}"));
            }
        }
    }

    /// Answers AI commands. Also runs while the window is hidden.
    pub fn serve_ai(&mut self) {
        commands::answer_waiting(self);
        while let Some(call) = self.control.as_ref().and_then(Server::poll) {
            commands::answer_ai(self, call);
        }
    }

    /// What the assistant gets to know along with a question.
    fn ai_context(&self) -> featherite_ai::Context {
        let doc = self.docs.get(self.active);
        let selected = doc.map(Document::selected_text).filter(|s| !s.is_empty());
        let problems = doc.map_or_else(Vec::new, |d| {
            let line = |at: usize| d.buffer.line_col(at.min(d.buffer.len_chars())).0 + 1;
            let real = d.findings().iter().filter(|f| f.kind != inspection::Kind::Typo);
            real.map(|f| format!("Line {}: {}", line(f.range.start), f.message)).collect()
        });
        featherite_ai::Context {
            project: self.root.path.clone(),
            file: doc.map(|d| d.path.clone()),
            line: doc.map(|d| d.buffer.line_col(d.head).0 + 1),
            selection: selected,
            problems,
            attached: Vec::new(),
        }
    }

    /// Only while an AI works in this window. The chat has the same menu.
    fn ai_access(&mut self, ui: &mut Ui) {
        let clients = self.control.as_ref().map_or(0, Server::clients);
        if clients == 0 || self.assistant.open {
            return;
        }
        let connected = "An AI is connected now";
        let label = self.access.label();
        let menu = main_menu::flat(ui, label, RichText::new(label), |ui| {
            for access in Access::ALL {
                if ui.selectable_label(self.access == access, access.label()).clicked() {
                    self.access = access;
                    ui.close();
                }
            }
        });
        menu.on_hover_text(connected);
    }

    fn go_to(&mut self, path: &Path, at: usize) {
        if path.is_absolute() || self.docs.iter().any(|d| d.path == path) {
            self.open(path);
        }
        if let Some(doc) = self.docs.get_mut(self.active).filter(|d| d.path == path) {
            doc.jump_to(at);
        }
    }

    fn show_library_class(&mut self, class: LibraryClass, text: &str, at: usize) {
        if let Some(doc) = self.docs.get(self.active) {
            self.visited.push((doc.path.clone(), doc.head));
                self.ahead.clear();
        }
        let new = Document::library_class(class, text);
        match self.docs.iter().position(|d| d.path == new.path) {
            Some(i) => {
                self.docs[i] = new;
                self.active = i;
            }
            None => {
                self.docs.push(new);
                self.active = self.docs.len() - 1;
            }
        }
        let doc = &mut self.docs[self.active];
        doc.jump_to(at);
        self.focus_editor = true;
    }

    /// Asks what to do when another program changed a file with unsaved changes.
    fn conflict_bar(&mut self, ui: &mut Ui) {
        let Some(doc) = self.docs.get_mut(self.active).filter(|d| d.conflict) else { return };
        let frame = Frame::new().fill(theme::raised()).inner_margin(Margin::symmetric(12, 7));
        let (mine, theirs) = frame
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label("Another program changed this file. Your changes are not saved.");
                    (ui.button("Keep my version").clicked(), ui.button("Load the other one").clicked())
                })
                .inner
            })
            .inner;
        if mine || theirs {
            self.focus_editor_next = true;
            ui.ctx().request_repaint();
        }
        if theirs {
            doc.conflict = false;
            if let Err(e) = doc.reload() {
                self.message = Some(format!("Can't read the file: {e}"));
            }
        } else if mine {
            self.save(self.active);
        }
    }

    /// Says what kind of text a library class is shown as.
    fn library_note(&mut self, ui: &mut Ui) {
        let doc = self.docs.get(self.active);
        if let Some(note) = doc.and_then(|d| d.preview.as_ref()) {
            Frame::new().fill(theme::raised()).inner_margin(Margin::symmetric(12, 7)).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(note);
            });
            return;
        }
        let Some(class) = doc.and_then(|d| d.library.as_ref()) else { return };
        let fill = if class.rewritten { theme::notice() } else { theme::raised() };
        let frame = Frame::new().fill(fill).inner_margin(Margin::symmetric(12, 7));
        let install = frame.show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_width(ui.available_width());
                if class.rewritten {
                    let (area, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                    Icon::Warning.paint(ui.painter(), area.center(), 15.0, theme::icon(theme::Strong::Yellow));
                }
                ui.label(&class.note);
                if !class.can_install {
                    return false;
                }
                let hint = "Downloads Vineflower, an open source decompiler (1.6 MB), from Maven Central";
                let text = if self.installing { "Downloading" } else { "Get the decompiler" };
                ui.add_enabled(!self.installing, egui::Button::new(text)).on_hover_text(hint).clicked()
            })
            .inner
        });
        if install.inner {
            if let Some(engine) = &self.engine {
                engine.install_decompiler(class.name.clone());
                self.installing = true;
            }
        }
    }

    fn poll_engine(&mut self) {
        while let Some(reply) = self.engine.as_ref().and_then(Engine::poll) {
            match reply {
                Reply::Ready { classes, problems, libraries } => {
                    let time = crate::STARTED.elapsed().as_millis();
                    featherite_control::log::write("info", &format!("{classes} library classes ready after {time} ms"));
                    // With other libraries, other things are wrong.
                    self.docs.iter_mut().for_each(|d| d.asked_check = None);
                    self.library_tree.set_libraries(libraries);
                    self.message = match problems.first() {
                        Some(p) => Some(format!("Can't read a library: {p}")),
                        None if classes > 0 => Some(format!("{classes} library classes ready")),
                        None => Some("No JDK found, so Java classes are missing".into()),
                    };
                }
                Reply::GradleDone(result) => {
                    self.gradle_running = None;
                    self.libraries.needs_gradle = result.is_err();
                    if result.is_ok() {
                        self.libraries = Libraries::find(&self.root.path, self.settings.jdk.as_deref());
                        // Gradle has just answered, so there is nothing left to load.
                        self.libraries.needs_gradle = false;
                    }
                    if let Err(e) = result {
                        featherite_control::log::write("error", &format!("{} could not load the project: {e}", self.tool_name()));
                        self.gradle_error = Some(e);
                    }
                }
                Reply::Completions { path, revision, start, items } => {
                    let current = self.docs.get(self.active).filter(|d| {
                        d.path == path && d.buffer.revision() == revision && d.head >= start
                    });
                    if let Some(doc) = current {
                        let word = doc.buffer.rope().slice(start..doc.head);
                        let done = items.len() == 1 && word == items[0].insert.as_str();
                        let useful = !items.is_empty() && !done;
                        self.popup = useful.then(|| Popup::new(path, start, items));
                    }
                }
                Reply::Definition { path, at } => {
                    // Already there, so the question is who uses it.
                    let here = self.docs.get(self.active).is_some_and(|d| {
                        let word = featherite_text::motion::word_at(&d.buffer, d.head);
                        d.path == path && word.is_some_and(|w| w.start == at)
                    });
                    if here {
                        self.find_usages();
                        continue;
                    }
                    if let Some(doc) = self.docs.get(self.active) {
                        self.visited.push((doc.path.clone(), doc.head));
                self.ahead.clear();
                    }
                    self.go_to(&path, at);
                }
                Reply::LibraryClasses { library, classes } => {
                    self.library_tree.set_classes(library, classes);
                }
                Reply::Opening(name) => self.decompiling = Some(name),
                Reply::LibraryClass { class, text, at } => {
                    self.decompiling = None;
                    self.installing = false;
                    self.show_library_class(class, &text, at);
                }
                Reply::DecompilerFailed(e) => {
                    self.installing = false;
                    self.message = Some(format!("Can't get the decompiler: {e}"));
                }
                Reply::Kinds(new) => {
                    self.kinds.extend(new);
                    self.classes = Some(Arc::new(self.kinds.keys().filter_map(|p| class_name(p)).collect()));
                    self.apply_rules();
                }
                Reply::Checked { path, revision, findings } => {
                    if let Some(doc) = self.docs.iter_mut().find(|d| d.path == path) {
                        let findings = findings.into_iter().filter(|f| f.is_wanted(&self.settings)).collect();
                        doc.set_findings(revision, findings);
                    }
                }
                Reply::Usages(Some((name, rows))) => {
                    let mut usages = Usages::searching(name);
                    usages.rows = Some(rows);
                    self.usages = Some(usages);
                }
                Reply::Renamed(plan) => self.finish_rename(plan),
                Reply::Described { path, revision, at, info } => {
                    let asked = |h: &&mut Hint| h.path == path && h.revision == revision && h.range.start == at;
                    if let Some(hint) = self.hint.as_mut().filter(asked) {
                        hint.info = info.clone();
                    }
                    self.described = Some(((path, revision, at), info));
                }
                Reply::Signature { path, at, help } => {
                    if self.parameters.as_ref().is_some_and(|p| p.0 == path && p.1 == at) {
                        self.parameters = help.map(|h| (path, at, Some(h)));
                    }
                }
                Reply::Usages(None) => {
                    self.usages = None;
                    if self.dock == Some(Dock::Usages) {
                        self.dock = None;
                    }
                    self.message = Some("Put the cursor on a name to find its usages".into());
                }
                Reply::NotFound => self.message = Some("No declaration found".into()),
                Reply::Package { library, name } => {
                    self.left = Some(Left::Files);
                    self.project_search.clear();
                    self.marked_folder = None;
                    let needed = self.library_tree.reveal(library, &name);
                    if let (Some(i), Some(engine)) = (needed, &self.engine) {
                        engine.list_library(i);
                    }
                }
                Reply::Folder(path) => {
                    self.left = Some(Left::Files);
                    self.project_search.clear();
                    self.root.reveal(&path);
                    self.marked_folder = Some(path);
                    self.follow_mark = true;
                }
            }
        }
    }

    /// Tells the engine about edits, and asks it for what the user wants.
    /// Shows new messages that matter in the corner.
    fn show_notices(&mut self, ui: &Ui) {
        if self.message != self.noticed {
            self.noticed.clone_from(&self.message);
            if let Some(text) = self.message.clone().filter(|m| !notice::is_routine(m)) {
                let undo = self.renamed.as_ref().is_some_and(|r| r.1 == text) || self.trashed.iter().any(|t| t.1 == text);
                self.notices.push(text, undo);
            }
        }
        let Some(text) = self.notices.show(ui) else { return };
        match self.trashed.iter().position(|t| t.1 == text) {
            Some(i) => self.restore_from_trash(i),
            None => self.wants_rename_undone = true,
        }
    }

    fn copy_file(&mut self, from: &Path, folder: &Path) {
        // The copy should have what is on the screen.
        for i in 0..self.docs.len() {
            if self.docs[i].path.starts_with(from) && self.docs[i].buffer.is_modified() && !self.save(i) {
                return;
            }
        }
        match file_copy::copy_into(from, folder) {
            Ok(path) => {
                self.root.refresh();
                self.root.reveal(&path);
                self.after_files_changed();
                if path.is_file() {
                    self.open(&path);
                }
            }
            Err(e) => self.message = Some(e),
        }
    }

    fn terminal_in(&mut self, folder: &Path, ctx: &egui::Context) {
        self.dock = Some(Dock::Terminal);
        self.focus_terminal = true;
        self.open_terminal(ctx);
        let Some(terminal) = &mut self.terminal else { return };
        if terminal.is_busy() {
            self.message = Some("Something still runs in the terminal".into());
        } else {
            terminal.send(file_copy::go_to_command(folder).as_bytes());
        }
    }

    pub(crate) fn move_to_trash(&mut self, path: &Path) -> Result<(), String> {
        new_file::trash(path)?;
        // Open tabs of it would bring the file back when saved.
        let mut open = Vec::new();
        while let Some(i) = self.docs.iter().position(|d| d.path.starts_with(path)) {
            open.push(self.docs[i].path.clone());
            self.close(i);
        }
        self.root.refresh();
        self.after_files_changed();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let message = format!("Moved {name} to the trash");
        self.message = Some(message.clone());
        // The same message again has to be shown again.
        self.noticed = None;
        self.trashed.push((path.to_owned(), message, open));
        Ok(())
    }

    pub(crate) fn last_trashed(&self) -> Option<usize> {
        self.trashed.len().checked_sub(1)
    }

    pub(crate) fn plugins_changed(&mut self) {
        self.apply_rules();
        self.find_additions();
        self.send_snippets();
    }

    fn send_snippets(&self) {
        if let Some(engine) = &self.engine {
            engine.use_snippets(self.plugins.snippets());
        }
    }

    /// Shows a panel by the name that the command for it uses.
    pub(crate) fn open_panel(&mut self, name: &str) -> Result<(), String> {
        match name {
            "files" => self.left = Some(Left::Files),
            "changes" if self.git.is_some() => self.left = Some(Left::Changes),
            "ai" => self.assistant.open = true,
            "build" => {
                self.gradle.as_mut().ok_or("This project uses neither Gradle nor Maven")?.open = true;
                self.assistant.open = false;
            }
            _ => self.dock = Some(commands::dock(name).ok_or_else(|| format!("There is no panel {name}"))?),
        }
        Ok(())
    }

    /// Uses other settings from now on, and keeps them.
    pub(crate) fn change_settings(&mut self, new: Settings, ctx: &egui::Context) {
        let before = std::mem::replace(&mut self.settings, new);
        self.settings_changed(&before, ctx);
    }

    fn settings_changed(&mut self, before: &Settings, ctx: &egui::Context) {
        if self.settings == *before {
            return;
        }
        let checks = |s: &Settings| (s.warnings, s.null_warnings, s.import_warnings, s.unused_warnings, s.hints_for_code, s.spelling);
        if checks(&self.settings) != checks(before) {
            self.docs.iter_mut().for_each(|d| d.asked_check = None);
        }
        self.settings.apply(ctx);
        if let Some(scale) = self.settings.scale.filter(|s| Some(*s) != before.scale) {
            ctx.set_zoom_factor(scale);
        }
        if let Err(e) = self.settings.save() {
            self.message = Some(format!("Can't save the settings: {e}"));
        }
    }

    pub(crate) fn restore_from_trash(&mut self, index: usize) {
        let (path, _, open) = self.trashed.remove(index);
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if let Err(e) = new_file::restore(&path) {
            self.message = Some(format!("Can't bring back {name}: {e}"));
            return;
        }
        self.root.refresh();
        self.root.reveal(&path);
        for file in open {
            self.open(&file);
        }
        self.after_files_changed();
        self.message = Some(format!("Brought back {name}"));
    }

    pub(crate) fn after_files_changed(&mut self) {
        self.kinds.retain(|path, _| path.exists());
        if let Some(engine) = &self.engine {
            engine.read_again();
        }
        if let Some(git) = &self.git {
            git.refresh();
        }
    }

    /// Explains what the mouse rests on.
    fn show_hint(&mut self, ui: &Ui) {
        let busy = self.popup.is_some() || self.has_dialog() || !self.settings.hints || ui.input(|i| i.pointer.any_down());
        let Some(doc) = self.docs.get(self.active).filter(|_| !busy) else {
            // A click on a button of the hint still has to reach it.
            if !ui.input(|i| i.pointer.any_down()) || self.popup.is_some() {
                self.hint = None;
            }
            if let (Some(hint), Some(doc)) = (&mut self.hint, self.docs.get(self.active)) {
                hint.show(ui, doc);
            }
            return;
        };
        self.hint = Hint::follow(self.hint.take(), doc, ui);
        let Some(hint) = self.hint.as_mut().filter(|h| h.is_due(ui)) else { return };
        if !std::mem::replace(&mut hint.asked, true) && doc.is_java() && !hint.range.is_empty() {
            if let Some(engine) = &self.engine {
                engine.describe(&doc.path, doc.buffer.rope(), hint.range.start, hint.revision);
            }
        }
        if let Some(fix) = hint.show(ui, doc) {
            self.hint = None;
            if let Some(doc) = self.docs.get_mut(self.active) {
                doc.apply_fix(&fix);
            }
            self.focus_editor_next = true;
        }
    }

    fn fix_action(&mut self, action: helpers::Action) {
        match action {
            helpers::Action::None => {}
            helpers::Action::Close => self.fixes = None,
            helpers::Action::Use(fix) => {
                self.fixes = None;
                if let Some(doc) = self.docs.get_mut(self.active) {
                    doc.apply_fix(&fix);
                }
                self.focus_editor_next = true;
            }
        }
    }

    fn has_dialog(&self) -> bool {
        self.pending.is_some()
            || self.refused.is_some()
            || self.new_branch.is_some()
            || self.palette.is_some()
            || self.settings_window.is_some()
            || self.marketplace.is_some()
            || self.new_file.is_some()
            || self.new_project.is_some()
            || self.delete.is_some()
            || self.rename.is_some()
            || self.search.open
    }

    /// Shift pressed twice, with nothing in between.
    fn pressed_shift_twice(&mut self, ui: &Ui) -> bool {
        const PAUSE: f64 = 0.35;
        let (events, now) = ui.input(|i| (i.events.clone(), i.time));
        let mut twice = false;
        for event in events {
            match event {
                egui::Event::Key { key: Key::ShiftLeft | Key::ShiftRight, pressed: true, repeat: false, .. } => {
                    twice |= self.last_shift.replace(now).is_some_and(|t| now - t <= PAUSE);
                }
                egui::Event::Key { key: Key::ShiftLeft | Key::ShiftRight, .. } => {}
                egui::Event::Key { .. } | egui::Event::Text(_) | egui::Event::PointerButton { .. } => self.last_shift = None,
                _ => {}
            }
        }
        if twice {
            self.last_shift = None;
        }
        twice
    }

    fn editable_docs(&self) -> Vec<(PathBuf, ropey::Rope)> {
        let open = self.docs.iter().filter(|d| !d.is_read_only());
        open.map(|d| (d.path.clone(), d.buffer.rope().clone())).collect()
    }

    pub(crate) fn start_rename(&mut self) {
        let Some(doc) = self.docs.get(self.active) else { return };
        let word = featherite_text::motion::word_at(&doc.buffer, doc.head);
        let name = word.map(|w| doc.buffer.rope().slice(w).to_string());
        match name.filter(|_| doc.is_java() && !doc.is_read_only()) {
            Some(name) => self.rename = Some(rename::Dialog::new(name, None)),
            None => self.message = Some("Put the cursor on a name in a Java file of this project to rename it".into()),
        }
    }

    /// Asks the engine, or renames a file directly if no code depends on it.
    pub(crate) fn run_rename(&mut self) {
        let Some(dialog) = &mut self.rename else { return };
        let new = dialog.name.trim().to_owned();
        let Some(engine) = &self.engine else { return };
        let Some(file) = dialog.file.clone() else {
            let Some(doc) = self.docs.get(self.active) else { return };
            (dialog.waiting, dialog.problem) = (true, None);
            return engine.rename(&doc.path, doc.head, new, self.editable_docs());
        };
        let same_folder = Path::new(&new).components().count() == 1 && !matches!(new.as_str(), "." | "..");
        if !same_folder || new.contains(['/', '\\']) {
            dialog.problem = Some("The name can't have a / in it".into());
            return;
        }
        let stem = |p: &Path| p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let is_java = |p: &Path| p.extension().is_some_and(|e| e == "java");
        let to = file.with_file_name(&new);
        if is_java(&file) && is_java(&to) {
            let open = self.docs.iter().find(|d| d.path == file).map(|d| d.buffer.rope().to_string());
            let text = open.or_else(|| std::fs::read_to_string(&file).ok()).unwrap_or_default();
            if let Some(at) = rename::class_in_file(&text, &stem(&file)) {
                (dialog.waiting, dialog.problem) = (true, None);
                return engine.rename(&file, at, stem(&to), self.editable_docs());
            }
        }
        if file.is_dir() && crate::search::walk(&file).any(|p| is_java(&p)) {
            dialog.problem = Some("Folders with Java files can't be renamed yet, as their packages would be wrong".into());
            return;
        }
        let plan = rename::Plan { old: dialog.old.clone(), new, changes: Vec::new(), moved: Some((file, to)) };
        self.finish_rename(Ok(plan));
    }

    fn finish_rename(&mut self, plan: Result<rename::Plan, String>) {
        // Closed while the engine was looking.
        let Some(mut dialog) = self.rename.take() else { return };
        let result = plan.and_then(|plan| self.apply_rename(&plan).map(|()| plan));
        match result {
            Ok(plan) => {
                let text = if plan.changes.is_empty() { format!("Renamed {} to {}", plan.old, plan.new) } else { plan.summary() };
                self.message = Some(text.clone());
                self.rename_result = Some(Ok(text.clone()));
                self.renamed = Some((plan, text));
                self.focus_editor_next = true;
            }
            Err(e) => {
                self.rename_result = Some(Err(e.clone()));
                (dialog.waiting, dialog.problem) = (false, Some(e));
                self.rename = Some(dialog).filter(|d| !d.by_ai);
            }
        }
    }

    fn undo_rename(&mut self) {
        let Some((plan, _)) = self.renamed.take() else { return };
        self.message = Some(match self.apply_rename(&plan.back()) {
            Ok(()) => format!("{} is called {} again", plan.new, plan.old),
            Err(e) => format!("Can't take the rename back: {e}"),
        });
    }

    fn apply_rename(&mut self, plan: &rename::Plan) -> Result<(), String> {
        plan.apply(&mut self.docs)?;
        if let Some((from, to)) = &plan.moved {
            // Open files of a renamed folder.
            for doc in &mut self.docs {
                if let Ok(inside) = doc.path.strip_prefix(from) {
                    doc.path = to.join(inside);
                }
            }
            if let Some(lines) = self.breakpoints.remove(from) {
                self.breakpoints.insert(to.clone(), lines);
            }
            self.kinds.remove(from);
            if let Some(engine) = &self.engine {
                engine.forget(from);
            }
        }
        for change in &plan.changes {
            let moved = plan.moved.as_ref().filter(|m| m.0 == change.path);
            let path = moved.map_or(&change.path, |m| &m.1);
            if let Some(doc) = self.docs.iter_mut().find(|d| d.path == *path) {
                // The others are on the disk already, and have to fit.
                if let Err(e) = doc.save() {
                    self.message = Some(format!("Can't save {}: {e}", doc.title()));
                }
            }
            if let Some(engine) = self.engine.as_ref().filter(|_| path.extension().is_some_and(|e| e == "java")) {
                engine.changed(path, &ropey::Rope::from_str(&change.after()));
            }
        }
        self.usages = None;
        if self.dock == Some(Dock::Usages) {
            self.dock = None;
        }
        self.root.refresh();
        if let Some(git) = &self.git {
            git.refresh();
        }
        Ok(())
    }

    /// Looks for everything that uses the name at the cursor.
    pub(crate) fn find_usages(&mut self) {
        let Some(doc) = self.docs.get(self.active) else { return };
        let Some(engine) = self.engine.as_ref().filter(|_| doc.is_java()) else {
            self.message = Some("Usages can only be found in Java files".into());
            return;
        };
        let name = featherite_text::motion::word_at(&doc.buffer, doc.head);
        let name = name.map(|w| doc.buffer.rope().slice(w).to_string()).unwrap_or_default();
        let open = self.docs.iter().filter(|d| d.is_java() && !d.is_read_only());
        let open = open.map(|d| (d.path.clone(), d.buffer.rope().clone())).collect();
        engine.usages(&doc.path, doc.buffer.rope(), doc.head, open);
        self.usages = Some(Usages::searching(name));
        self.dock = Some(Dock::Usages);
    }

    fn update_engine(&mut self, force_completion: bool) {
        if let Some(wish) = self.docs.get_mut(self.active).and_then(|d| d.wants_ai.take()) {
            self.ask_about_code(wish);
        }
        if let Some(text) = self.terminal.as_mut().and_then(|t| t.wants_ai.take()) {
            self.assistant.wish(Wish::Ask, Attached { title: "Output of the terminal".into(), text: Some(text) });
        }
        if self.docs.get_mut(self.active).is_some_and(|d| std::mem::take(&mut d.wants_usages)) {
            self.find_usages();
        }
        if self.docs.get_mut(self.active).is_some_and(|d| std::mem::take(&mut d.wants_rename)) {
            self.start_rename();
        }
        let undone = self.docs.iter_mut().fold(false, |any, d| std::mem::take(&mut d.wants_rename_undone) | any);
        if undone | std::mem::take(&mut self.wants_rename_undone) {
            self.undo_rename();
        }
        let (Some(engine), Some(doc)) = (&self.engine, self.docs.get_mut(self.active)) else { return };
        if !doc.is_java() {
            return self.suggest_by_rules(force_completion);
        }
        let typed = doc.typed.take();
        let wants_definition = std::mem::take(&mut doc.wants_definition);
        let (rope, revision) = (doc.buffer.rope(), doc.buffer.revision());
        let edited = doc.synced != revision;
        if edited && !doc.is_read_only() {
            engine.changed(&doc.path, rope);
            doc.synced = revision;
        }
        if wants_definition {
            engine.define(&doc.path, rope, doc.head, doc.is_read_only());
        }
        if doc.is_read_only() {
            self.popup = None;
            return;
        }
        // Checking waits for a pause in typing.
        let pause = std::time::Duration::from_secs_f32(self.settings.check_delay);
        if edited {
            self.last_edit = std::time::Instant::now();
        }
        if doc.asked_check != Some(revision) {
            if revision == 0 || self.last_edit.elapsed() >= pause {
                engine.check(&doc.path, rope, revision);
                doc.asked_check = Some(revision);
            } else if let Some(ctx) = &self.ctx {
                ctx.request_repaint_after(pause);
            }
        }
        // The popup stays while the cursor is in the word it belongs to.
        let in_word = self.popup.as_ref().is_some_and(|p| {
            p.path == doc.path
                && p.start <= doc.head
                && rope.slice(p.start..doc.head).chars().all(featherite_text::motion::is_ident)
        });
        if !in_word {
            self.popup = None;
        }
        let starts = self.settings.suggest_while_typing && typed.is_some_and(|c| c == '.' || featherite_text::motion::is_ident(c) || c == ' ' && after_new(rope, doc.head));
        if force_completion || starts || (edited && in_word) {
            engine.complete(&doc.path, rope, doc.head, revision);
        }
        // Once shown, they follow the cursor until the call ends.
        let moved = self.parameters.as_ref().is_some_and(|p| p.0 == doc.path && (p.1 != doc.head || edited));
        let begins = self.settings.parameter_help && matches!(typed, Some('(' | ','));
        if std::mem::take(&mut self.wants_parameters) || begins || moved {
            engine.signature(&doc.path, rope, doc.head);
            let known = self.parameters.take().filter(|p| p.0 == doc.path).and_then(|p| p.2);
            self.parameters = Some((doc.path.clone(), doc.head, known));
        }
    }

    fn popup_action(&mut self, action: popup::Action) {
        match action {
            popup::Action::None => {}
            popup::Action::Close => self.popup = None,
            popup::Action::Accept => {
                let Some(popup) = self.popup.take() else { return };
                if let Some(doc) = self.docs.get_mut(self.active).filter(|d| d.path == popup.path) {
                    doc.accept(popup.start, popup.selected());
                    self.focus_editor = true;
                }
            }
        }
    }

    #[cfg(test)]
    pub fn active_caret(&self) -> Option<egui::Rect> {
        self.docs.get(self.active)?.caret
    }

    #[cfg(test)]
    pub fn icon_of(&self, file: &str) -> Icon {
        let none = Kinds::new();
        let kinds = if self.libraries.needs_gradle { &none } else { &self.kinds };
        icon_of(&self.root.path.join(file), kinds)
    }

    #[cfg(test)]
    pub fn show_panel(&mut self, dock: Dock) {
        self.dock = Some(dock);
    }

    #[cfg(test)]
    pub fn has_message(&self) -> bool {
        self.message.is_some()
    }

    #[cfg(test)]
    pub fn active_line(&self) -> Option<String> {
        let doc = self.docs.get(self.active)?;
        Some(doc.buffer.line(doc.buffer.line_col(doc.head).0).to_string())
    }

    #[cfg(test)]
    pub fn put_cursor_after(&mut self, text: &str) {
        let doc = &mut self.docs[self.active];
        let all = doc.buffer.rope().to_string();
        let byte = all.find(text).expect("text is in the file") + text.len();
        doc.move_to(all[..byte].chars().count(), false);
    }

    #[cfg(test)]
    pub fn ask_for_definition(&mut self) {
        self.docs[self.active].wants_definition = true;
    }

    #[cfg(test)]
    pub fn active_title(&self) -> Option<String> {
        self.docs.get(self.active).map(Document::title)
    }

    #[cfg(test)]
    pub fn active_selection(&self) -> Option<String> {
        self.docs.get(self.active).map(Document::selected_text)
    }

    pub fn has_unsaved(&self) -> bool {
        self.docs.iter().any(|d| d.buffer.is_modified())
    }

    /// Saves what the user stopped typing in, and takes over changes that
    /// other programs made to files without unsaved changes.
    fn auto_save(&mut self, ui: &Ui) {
        let pause = std::time::Duration::from_secs_f32(self.settings.save_delay);
        let focus = |wanted: bool| {
            let event = egui::Event::WindowFocused(wanted);
            ui.input(|i| i.events.contains(&event))
        };
        let (came_back, left) = (focus(true), focus(false));
        if came_back {
            self.root.refresh();
        }
        for i in 0..self.docs.len() {
            let doc = &mut self.docs[i];
            if let Some(picture) = doc.picture.as_mut().filter(|_| came_back) {
                picture.refresh(&doc.path);
            }
            if came_back && !doc.buffer.is_modified() && doc.changed_on_disk() {
                // A file that was deleted stays open as it was.
                let _ = doc.reload();
            }
            if !self.settings.auto_save || doc.conflict || !doc.buffer.is_modified() {
                continue;
            }
            if doc.has_settled(pause) || self.settings.save_on_leave && (left || i != self.active) {
                self.save_quietly(i);
            } else {
                ui.ctx().request_repaint_after(pause);
            }
        }
    }

    /// Says nothing when it works.
    fn save_quietly(&mut self, index: usize) -> bool {
        let before = self.message.clone();
        if self.docs[index].conflict {
            return false;
        }
        let saved = self.save(index);
        if saved {
            self.message = before;
        }
        saved
    }

    pub(crate) fn save(&mut self, index: usize) -> bool {
        let Some(doc) = self.docs.get_mut(index) else { return true };
        if doc.is_read_only() {
            self.message = Some("This can only be looked at, not changed".into());
            return false;
        }
        if doc.changed_on_disk() && !doc.conflict {
            doc.conflict = true;
            let name = doc.title();
            self.message = Some(format!(
                "Another program changed {name}. Save again to replace it with your version"
            ));
            return false;
        }
        doc.tidy(self.settings.trim_spaces, self.settings.final_newline);
        let result = doc.save();
        self.message = Some(match &result {
            Ok(()) => format!("Saved {}", doc.title()),
            Err(e) => format!("Can't save {}: {e}", doc.title()),
        });
        if let (Ok(()), Some(git)) = (&result, &self.git) {
            git.refresh();
        }
        if result.is_ok() {
            self.compile(index);
        }
        result.is_ok()
    }

    /// Asks the compiler about a saved file, if the user wants that.
    fn compile(&mut self, index: usize) {
        let Some(doc) = self.docs.get(index).filter(|d| d.is_java() && self.settings.compile_on_save) else { return };
        let Some(ctx) = self.ctx.clone() else { return };
        self.compiler.ask(&self.root.path, &doc.path, doc.buffer.revision(), &self.libraries, move || ctx.request_repaint());
    }

    fn poll_compiler(&mut self, ctx: &egui::Context) {
        let ctx = ctx.clone();
        let Some(answer) = self.compiler.poll(&self.root.path, move || ctx.request_repaint()) else { return };
        if let Some(doc) = self.docs.iter_mut().find(|d| d.path == answer.path && d.buffer.revision() == answer.revision) {
            let found = compile_check::findings(&doc.buffer, &answer.found);
            doc.set_compiled(answer.revision, found);
        }
    }

    fn request_close(&mut self, index: usize) {
        let changed = self.docs.get(index).is_some_and(|d| d.buffer.is_modified());
        if changed && self.settings.auto_save && self.save_quietly(index) {
            return self.close(index);
        }
        match self.docs.get(index) {
            Some(d) if d.buffer.is_modified() => self.pending = Some(Pending::CloseTab(index)),
            Some(_) => self.close(index),
            None => {}
        }
    }

    pub(crate) fn close(&mut self, index: usize) {
        self.docs.remove(index);
        if self.active > index || self.active >= self.docs.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.focus_editor = true;
    }

    fn shortcuts(&mut self, ui: &Ui) {
        if self.has_dialog() {
            return;
        }
        // In the terminal, Ctrl+R and the like belong to the shell.
        if self.dock == Some(Dock::Terminal) && ui.memory(|m| m.has_focus(Terminal::id())) {
            return;
        }
        if self.pressed_shift_twice(ui) {
            return self.open_palette(ui);
        }
        // Without a file or a text field, undo is about files.
        if !self.trashed.is_empty() && ui.memory(|m| m.focused().is_none()) && keys::take(ui, |i| i == Item::Undo).is_some() {
            return self.restore_from_trash(self.trashed.len() - 1);
        }
        // The editor and the debugger look for their own.
        let own = [
            Item::Undo,
            Item::Redo,
            Item::Comment,
            Item::Duplicate,
            Item::DeleteLine,
            Item::LineUp,
            Item::LineDown,
            Item::Suggest,
            Item::StepOver,
            Item::StepInto,
            Item::StepOut,
            Item::Continue,
        ];
        if let Some(item) = keys::take(ui, |item| !own.contains(&item)) {
            self.choose(item, ui.ctx());
        }
    }

    fn change_zoom(&mut self, ctx: &egui::Context, change: fn(&egui::Context)) {
        self.usual_zoom.get_or_insert(ctx.zoom_factor());
        change(ctx);
    }

    /// Saves everything, runs `start` and shows the console.
    pub fn run(
        &mut self,
        start: impl FnOnce(&mut Runner, &[PathBuf]) -> Result<(), String>,
    ) -> Result<(), String> {
        for index in 0..self.docs.len() {
            if self.docs[index].buffer.is_modified() && !self.save(index) {
                return Err(self.message.clone().unwrap_or_default());
            }
        }
        self.debug = None;
        let runner = self.runner.as_mut().ok_or("The window is still starting")?;
        start(runner, &self.libraries.jars)?;
        self.dock = Some(Dock::Console);
        Ok(())
    }

    fn run_again(&mut self) {
        if let Err(e) = self.run(|r, _| r.again()) {
            self.message = Some(format!("Can't run it again: {e}"));
        }
    }

    fn run_selected(&mut self) {
        if let Err(e) = self.run(|r, jars| r.start(r.selected, jars, None)) {
            self.message = Some(format!("Can't run: {e}"));
        }
    }

    /// Starts a run configuration with the debugger attached.
    pub fn debug(&mut self, index: usize, ctx: &egui::Context) -> Result<(), String> {
        let port = debug::free_port().map_err(|e| format!("No free port for the debugger: {e}"))?;
        self.run(|r, jars| r.start(index, jars, Some(port)))?;
        let ctx = ctx.clone();
        let session = Session::attach(port, move || ctx.request_repaint());
        session.debugger.break_on_exceptions(false, true);
        self.debug = Some(session);
        self.send_breakpoints();
        Ok(())
    }

    fn send_breakpoints(&mut self) {
        let Some(session) = &self.debug else { return };
        session.set_breakpoints(&self.breakpoints, |path| {
            let open = self.docs.iter().find(|d| d.path == path);
            open.map(|d| d.buffer.rope().to_string()).or_else(|| std::fs::read_to_string(path).ok())
        });
        self.sent_breakpoints.clone_from(&self.breakpoints);
    }

    fn poll_debugger(&mut self, ui: &Ui) {
        if self.debug.is_some() && self.sent_breakpoints != self.breakpoints {
            self.send_breakpoints();
        }
        let Some(session) = &mut self.debug else { return };
        let steps = [Item::Continue, Item::StepOver, Item::StepInto, Item::StepOut];
        match keys::take(ui, |item| steps.contains(&item)) {
            Some(Item::Continue) if session.stopped.is_some() => session.debugger.resume(),
            Some(Item::StepOver) => session.step(Step::Over),
            Some(Item::StepInto) => session.step(Step::Into),
            Some(Item::StepOut) => session.step(Step::Out),
            _ => {}
        }
        let stopped = session.poll();
        if session.ended {
            self.debug = None;
        }
        if stopped {
            self.dock = Some(Dock::Debugger);
            self.show_frame();
        }
    }

    /// The project file and line (from 0) of the chosen stack frame.
    fn stopped_at(&self) -> Option<(PathBuf, usize)> {
        let frame = self.debug.as_ref()?.current()?;
        let class = frame.class.replace('/', ".");
        let path = crate::runner::source_of(&self.root.path, &class, frame.file.as_ref()?)?;
        Some((path, frame.line?.checked_sub(1)?))
    }

    fn show_frame(&mut self) {
        if let Some((path, line)) = self.stopped_at() {
            self.open(&path);
            if let Some(doc) = self.docs.get_mut(self.active).filter(|d| d.path == path) {
                doc.go_to(line, 0, 0);
            }
        }
    }

    /// Laid out from the right, so the last one drawn is on the left.
    fn run_controls(&mut self, ui: &mut Ui) {
        let Some(runner) = self.runner.as_mut().filter(|r| !r.configs.is_empty()) else { return };
        let selected = runner.selected;
        let running = runner.is_running();
        let stop = ui.add_enabled_ui(running, |ui| {
            icons::button(ui, Icon::Stop, "Stop", false, Icon::Stop.color())
        });
        if stop.inner.clicked() {
            runner.stop();
        }
        if icons::button(ui, Icon::Debug, "Debug", false, Icon::Debug.color()).clicked() {
            if let Err(e) = self.debug(selected, ui.ctx()) {
                self.message = Some(format!("Can't debug: {e}"));
            }
        }
        if icons::button(ui, Icon::Run, &keys::hint("Run", Item::Run), false, Icon::Run.color()).clicked() {
            self.run_selected();
        }
        let last = self.runner.as_ref().and_then(Runner::can_repeat);
        if let Some(name) = last.map(|n| keys::hint(&format!("Rerun {n}"), Item::Rerun)) {
            if icons::button(ui, Icon::Reload, &name, false, Icon::Run.color()).clicked() {
                self.run_again();
            }
        }
        let Some(runner) = self.runner.as_mut() else { return };
        let selected = runner.selected;
        let name = runner.configs.get(selected).map_or("", |c| c.name.as_str());
        let mut chosen = selected;
        main_menu::flat(ui, &format!("Run configuration: {name}"), RichText::new(name), |ui| {
            for (i, config) in runner.configs.iter().enumerate() {
                if ui.selectable_label(selected == i, &config.name).clicked() {
                    chosen = i;
                    ui.close();
                }
            }
        });
        runner.selected = chosen;
    }

    pub(crate) fn choose(&mut self, item: Item, ctx: &egui::Context) {
        let doc = self.docs.get_mut(self.active);
        match item {
            Item::NewFile => self.new_file = Some(NewFile::new(self.current_folder(), None)),
            Item::NewProject => {
                self.new_project = Some(NewProject::new(plugins::templates(&self.plugins)));
            }
            Item::OpenProject if self.picking.is_none() => self.picking = Some(start::ask_for_folder(ctx)),
            Item::OpenProject => {}
            Item::NewBranch => match &self.git {
                Some(git) => self.new_branch = Some(branches::Dialog::new(git)),
                None => self.message = Some("This project has no Git repository".into()),
            },
            Item::GoToFile => self.palette = Some(Palette::new(&self.root.path, self.recent_names(), self.symbols(), "", ctx)),
            Item::Save => {
                self.save(self.active);
            }
            Item::SaveAll => {
                for i in 0..self.docs.len() {
                    if self.docs[i].buffer.is_modified() {
                        self.save(i);
                    }
                }
            }
            Item::CloseTab => self.request_close(self.active),
            Item::Settings => self.open_settings(),
            Item::Plugins => self.marketplace = Some(Marketplace::new()),
            Item::Undo => doc.into_iter().for_each(Document::undo),
            Item::Redo => doc.into_iter().for_each(Document::redo),
            Item::Find => {
                if let Some(doc) = doc.filter(|d| d.picture.is_none()) {
                    self.find.open(doc);
                }
            }
            Item::Comment => doc.into_iter().for_each(Document::toggle_comment),
            Item::Duplicate => doc.into_iter().for_each(Document::duplicate),
            Item::DeleteLine => doc.into_iter().for_each(Document::delete_lines),
            Item::LineUp => doc.into_iter().for_each(|d| d.move_lines(false)),
            Item::LineDown => doc.into_iter().for_each(|d| d.move_lines(true)),
            Item::Format => self.format(),
            Item::TidyImports => {
                let count = doc.map_or(0, Document::remove_unused_imports);
                self.message = Some(match count {
                    0 => "There are no unused imports".into(),
                    1 => "Removed 1 import".into(),
                    n => format!("Removed {n} imports"),
                });
            }
            Item::QuickFix => {
                let Some(doc) = doc else { return };
                let items = doc.fixes_here();
                if items.is_empty() {
                    self.message = Some("There is nothing to fix here".into());
                } else {
                    self.popup = None;
                    self.fixes = Some(Fixes::new(doc.path.clone(), doc.buffer.revision(), items));
                }
            }
            Item::NextProblem | Item::PreviousProblem => {
                let found = doc.and_then(|d| d.next_problem(item == Item::NextProblem));
                self.message = Some(found.unwrap_or_else(|| "No problems in this file".into()));
            }
            Item::Parameters => self.wants_parameters = true,
            Item::Structure => self.open_finder("@", ctx),
            Item::GoToLine => self.open_finder(":", ctx),
            Item::Declaration => doc.into_iter().for_each(|d| d.wants_definition = true),
            Item::Rename => self.start_rename(),
            Item::Usages => self.find_usages(),
            Item::Back => self.go_back(),
            Item::Forward => self.travel(false),
            Item::SearchProject => self.open_search(),
            Item::Run => self.run_selected(),
            Item::Rerun => self.run_again(),
            Item::Debug => {
                let selected = self.runner.as_ref().map_or(0, |r| r.selected);
                if let Err(e) = self.debug(selected, ctx) {
                    self.message = Some(format!("Can't debug: {e}"));
                }
            }
            Item::Stop => self.runner.iter_mut().for_each(Runner::stop),
            Item::AskAi => self.toggle_assistant(),
            Item::ReloadGradle => self.reload_gradle(ctx),
            Item::NextTab | Item::PreviousTab if !self.docs.is_empty() => {
                let step = if item == Item::NextTab { 1 } else { self.docs.len() - 1 };
                self.active = (self.active + step) % self.docs.len();
                self.focus_editor = true;
            }
            Item::Larger => self.change_zoom(ctx, egui::gui_zoom::zoom_in),
            Item::Smaller => self.change_zoom(ctx, egui::gui_zoom::zoom_out),
            Item::UsualSize => {
                if let Some(zoom) = self.usual_zoom.take() {
                    ctx.set_zoom_factor(zoom);
                }
            }
            Item::NextTab | Item::PreviousTab => {}
            Item::Suggest => self.wants_suggestions = true,
            Item::StepOver | Item::StepInto | Item::StepOut | Item::Continue => {
                let Some(session) = self.debug.as_ref().filter(|s| s.stopped.is_some()) else {
                    self.message = Some("The program is not stopped".into());
                    return;
                };
                match item {
                    Item::StepOver => session.step(Step::Over),
                    Item::StepInto => session.step(Step::Into),
                    Item::StepOut => session.step(Step::Out),
                    _ => session.debugger.resume(),
                }
            }
        }
    }

    fn go_back(&mut self) {
        self.travel(true);
    }

    fn travel(&mut self, back: bool) {
        let here = self.docs.get(self.active).map(|d| (d.path.clone(), d.head));
        let (from, to) = match back {
            true => (&mut self.visited, &mut self.ahead),
            false => (&mut self.ahead, &mut self.visited),
        };
        // Files that are gone, or where the cursor is already, are no step.
        let open = |path: &Path, docs: &[Document]| path.is_file() || docs.iter().any(|d| d.path == path);
        while let Some((path, at)) = from.pop() {
            if here.as_ref() == Some(&(path.clone(), at)) || !open(&path, &self.docs) {
                continue;
            }
            to.extend(here);
            self.travelling = true;
            return self.go_to(&path, at);
        }
    }

    /// Plugins that were installed by the user.
    pub fn use_plugins(&mut self, store: Store) {
        self.plugins = store;
        self.apply_rules();
        self.find_additions();
    }

    fn apply_rules(&mut self) {
        for doc in &mut self.docs {
            doc.set_rules(self.plugins.schema(&doc.title()).cloned(), self.classes.clone());
        }
    }

    fn build_script(&self) -> Option<PathBuf> {
        let names = ["build.gradle.kts", "build.gradle"];
        names.iter().map(|n| self.root.path.join(n)).find(|p| p.is_file())
    }

    fn find_additions(&mut self) {
        let script = self.build_script().and_then(|p| std::fs::read_to_string(p).ok());
        let script = script.unwrap_or_default();
        let found = self.plugins.additions(&script).into_iter();
        let found = found.map(|a| (a.clone(), plugins::defaults(&a.fields))).collect();
        if let Some(gradle) = &mut self.gradle {
            gradle.offers = found;
        }
    }

    /// Changes the build script in the editor, so it can be seen and undone.
    pub(crate) fn extend_build(&mut self, addition: &GradleAddition, values: &Values) -> Result<(), String> {
        let path = self.build_script().ok_or("There is no build script")?;
        self.open(&path);
        let doc = self.docs.iter_mut().find(|d| d.path == path).ok_or("Can't open the build script")?;
        let old = doc.buffer.rope().to_string();
        let kotlin = path.extension().is_some_and(|e| e == "kts");
        let new = plugins::add_to_gradle(&old, kotlin, addition, values)?;
        doc.select(0, doc.buffer.len_chars());
        doc.insert(&new);
        if !self.save(self.active) {
            return Err(self.message.clone().unwrap_or_default());
        }
        self.libraries.needs_gradle = true;
        self.find_additions();
        self.message = Some(match addition.run.as_str() {
            "" => "Added. Load the Gradle project to use it".into(),
            task => format!("Added. Load the Gradle project, then run {task}"),
        });
        Ok(())
    }

    fn show_marketplace(&mut self, ui: &Ui) {
        let Some(window) = &mut self.marketplace else { return };
        let (open, changed) = window.show(ui, &mut self.plugins);
        if changed {
            self.plugins_changed();
        }
        if !open {
            self.marketplace = None;
            self.focus_editor_next = true;
        }
    }

    /// Suggestions for files that plugins have rules for.
    fn suggest_by_rules(&mut self, force: bool) {
        let Some(doc) = self.docs.get_mut(self.active).filter(|d| !d.is_java()) else { return };
        let typed = doc.typed.take().is_some();
        let revision = doc.buffer.revision();
        let edited = std::mem::replace(&mut doc.synced, revision) != revision;
        let here = self.popup.as_ref().is_some_and(|p| p.path == doc.path);
        if force || typed && self.settings.suggest_while_typing || here && edited {
            let title = doc.title();
            let found = if crate::gradle_complete::is_script(&title) {
                let text = doc.buffer.rope().slice(..doc.head).to_string();
                let folder = doc.path.parent().unwrap_or(&self.root.path);
                // Modules are named from the folder with the settings.
                let root = if title.starts_with("settings.") { folder } else { &self.root.path };
                let (typed, items) = crate::gradle_complete::complete(&title, &text, root);
                Some((doc.head - typed, items))
            } else {
                doc.rule_suggestions()
            };
            let word = |start: usize| doc.buffer.rope().slice(start..doc.head).to_string();
            let found = found.filter(|(start, items)| {
                let done = items.len() == 1 && items[0].insert == word(*start);
                !items.is_empty() && !done
            });
            self.popup = found.map(|(start, items)| Popup::new(doc.path.clone(), start, items));
        } else if here && self.popup.as_ref().is_some_and(|p| doc.head < p.start) {
            self.popup = None;
        }
    }

    /// Folder for new files: where the open file is, or the project.
    fn current_folder(&self) -> PathBuf {
        let doc = self.docs.get(self.active).filter(|d| d.library.is_none());
        let folder = doc.and_then(|d| d.path.parent()).filter(|p| p.starts_with(&self.root.path));
        folder.unwrap_or(&self.root.path).to_owned()
    }

    fn show_file_dialogs(&mut self, ui: &Ui) {
        let root = self.root.path.clone();
        match self.new_file.as_mut().map(|d| d.show(ui, &root, &self.plugins.new_files())) {
            Some(new_file::Action::Created(path, kind)) => {
                self.new_file = None;
                self.root.refresh();
                self.root.reveal(&path);
                if kind != new_file::Kind::Folder {
                    self.open(&path);
                    self.focus_editor_next = true;
                    if let (Some(engine), Some(doc)) = (&self.engine, self.docs.get(self.active)) {
                        engine.changed(&doc.path, doc.buffer.rope());
                    }
                }
                if let Some(git) = &self.git {
                    git.refresh();
                }
            }
            Some(new_file::Action::Close) => self.new_file = None,
            Some(new_file::Action::None) | None => {}
        }
        match self.new_project.as_mut().map(|d| d.show(ui)) {
            Some(new_project::Action::Created(folder)) => {
                self.new_project = None;
                self.switch_project(folder);
            }
            Some(new_project::Action::Close) => self.new_project = None,
            Some(new_project::Action::None) | None => {}
        }
        match self.refused.as_ref().map(|r| r.show(ui)) {
            Some(Answer::Close) => self.refused = None,
            Some(Answer::Bytes(path)) => {
                self.refused = None;
                if let Some(preview) = preview::bytes(&path) {
                    self.docs.push(Document::preview(&path, preview));
                    self.active = self.docs.len() - 1;
                }
            }
            Some(Answer::None) | None => {}
        }
        match self.new_branch.as_mut().map(|d| d.show(ui)) {
            Some(branches::Action::Create(name)) => {
                self.new_branch = None;
                self.focus_editor_next = true;
                self.change_branch(name.clone(), move |repo| repo.create_branch(&name).and_then(|()| repo.switch(&name)));
            }
            Some(branches::Action::Close) => {
                self.new_branch = None;
                self.focus_editor_next = true;
            }
            Some(branches::Action::None) | None => {}
        }
        match self.rename.as_mut().map(|d| d.show(ui)) {
            Some(rename::Action::Rename) => self.run_rename(),
            Some(rename::Action::Close) => {
                self.rename = None;
                self.focus_editor_next = true;
            }
            Some(rename::Action::None) | None => {}
        }
        if let Some(answer) = self.delete.as_ref().and_then(|d| d.show(ui)) {
            if let Some(Delete(path)) = self.delete.take().filter(|_| answer) {
                if let Err(e) = self.move_to_trash(&path) {
                    self.message = Some(format!("Can't move it to the trash: {e}"));
                }
            }
        }
    }

    /// Shows another project in this window, without losing anything.
    fn switch_project(&mut self, project: PathBuf) {
        if project == self.root.path {
            return;
        }
        let running = self.runner.as_ref().is_some_and(Runner::is_running)
            || self.debug.is_some()
            || self.terminal.as_ref().is_some_and(Terminal::is_busy);
        if running {
            let name = project.file_name().unwrap_or_default().to_string_lossy().into_owned();
            self.message = Some(format!("{name} opens in a new window, as a program is still running here"));
            return self.open_window(&project);
        }
        for i in 0..self.docs.len() {
            if self.settings.auto_save && self.docs[i].buffer.is_modified() {
                self.save_quietly(i);
            }
        }
        if self.has_unsaved() {
            self.pending = Some(Pending::Switch(project));
        } else {
            self.switch_to = Some(project);
        }
        self.remember_files(true);
    }

    fn poll_picking(&mut self) {
        let Some(answer) = self.picking.as_ref().and_then(|p| p.try_recv().ok()) else { return };
        self.picking = None;
        match answer {
            Ok(Some(folder)) => self.switch_project(folder),
            Ok(None) => {}
            Err(e) => self.message = Some(format!("Can't choose a folder: {e}")),
        }
    }

    fn open_window(&mut self, project: &Path) {
        let program = std::env::current_exe();
        let opened = program.and_then(|p| std::process::Command::new(p).arg(project).spawn());
        if let Err(e) = opened {
            self.message = Some(format!("Can't open another window: {e}"));
        }
    }

    fn open_settings(&mut self) {
        self.settings_window = Some(SettingsWindow::new(crate::libraries::all_jdks()));
    }

    fn show_settings(&mut self, ui: &Ui) {
        let Some(window) = &mut self.settings_window else { return };
        let program = std::env::current_exe().unwrap_or_else(|_| "featherite".into());
        let setup = featherite_ai::setup_command(&program, &self.root.path);
        let before = self.settings.clone();
        let open = window.show(ui, &mut self.settings, Some(&setup));
        self.settings_changed(&before, ui.ctx());
        if !open {
            self.settings_window = None;
            self.focus_editor = true;
        }
    }

    /// The right side has room for one panel.
    fn ask_about(&mut self, path: &Path) {
        self.assistant.wish(Wish::Ask, assistant_panel::about_file(&self.root.path, path));
    }

    /// The code that a right click in the editor was about.
    fn ask_about_code(&mut self, wish: Wish) {
        let Some(doc) = self.docs.get(self.active) else { return };
        let range = doc.subject();
        let (first, last) = (doc.buffer.line_col(range.start).0 + 1, doc.buffer.line_col(range.end).0 + 1);
        let inside = doc.path.strip_prefix(&self.root.path).unwrap_or(&doc.path).display().to_string();
        let title = match (first, last) {
            _ if range.len() == doc.buffer.len_chars() => inside,
            (a, b) if a == b => format!("{inside}, line {a}"),
            (a, b) => format!("{inside}, lines {a} to {b}"),
        };
        let text = doc.buffer.rope().slice(range).to_string();
        self.assistant.wish(wish, Attached { title, text: Some(text) });
    }

    /// Puts code from the chat where the cursor is.
    fn insert_code(&mut self, code: &str) {
        match self.docs.get_mut(self.active).filter(|d| !d.is_read_only()) {
            Some(doc) => {
                doc.insert(code);
                self.focus_editor_next = true;
            }
            None => self.message = Some("Open a file that can be changed first".into()),
        }
    }

    /// Opens `src/Main.java:12`.
    fn open_place(&mut self, place: &str) {
        let (path, rest) = place.split_once(':').unwrap_or((place, ""));
        self.open(&self.root.path.join(path));
        let line = rest.split(|c: char| !c.is_ascii_digit()).next().and_then(|l| l.parse::<usize>().ok());
        if let (Some(line), Some(doc)) = (line, self.docs.get_mut(self.active)) {
            doc.go_to(line.saturating_sub(1).min(doc.buffer.len_lines() - 1), 0, 0);
        }
    }

    fn chat_action(&mut self, action: assistant_panel::Action, ctx: &egui::Context) {
        use assistant_panel::Action;
        match action {
            Action::Access(access) => self.access = access,
            Action::Model(ai_model) => self.change_settings(Settings { ai_model, ..self.settings.clone() }, ctx),
            Action::Effort(ai_effort) => self.change_settings(Settings { ai_effort, ..self.settings.clone() }, ctx),
            Action::Insert(code) => self.insert_code(&code),
            Action::Open(place) => self.open_place(&place),
        }
    }

    fn toggle_assistant(&mut self) {
        self.assistant.toggle();
        if let Some(gradle) = self.gradle.as_mut().filter(|_| self.assistant.open) {
            gradle.open = false;
        }
    }

    /// Gradle or Maven.
    fn tool_name(&self) -> &'static str {
        self.gradle.as_ref().map_or("Gradle", |g| g.name)
    }

    fn reload_gradle(&mut self, ctx: &egui::Context) {
        if let Some(gradle) = &mut self.gradle {
            gradle.load(&self.root.path, self.libraries.jdk.clone(), ctx);
        }
        if let Some(engine) = self.engine.as_ref().filter(|_| self.gradle_running.is_none()) {
            engine.ask_gradle();
            self.gradle_error = None;
            self.gradle_running = Some(std::time::Instant::now());
        }
    }

    fn show_gradle(&mut self, ui: &mut Ui) {
        let Some(gradle) = &mut self.gradle else { return };
        gradle.poll();
        if !gradle.open || self.assistant.open {
            return;
        }
        let action = Panel::right("gradle")
            .resizable(true)
            .default_size(300.0)
            .min_size(220.0)
            
                .frame(theme::pane(theme::panel(), Margin::symmetric(10, 4)))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                gradle.show(ui)
            })
            .inner;
        match action {
            gradle_panel::Action::None => {}
            gradle_panel::Action::Reload => self.reload_gradle(ui.ctx()),
            gradle_panel::Action::Add(addition, values) => {
                if let Err(e) = self.extend_build(&addition, &values) {
                    self.message = Some(format!("Can't change the build script: {e}"));
                }
            }
            gradle_panel::Action::Run(tasks) => {
                if let Err(e) = self.run(|r, _| r.start_gradle(tasks)) {
                    self.message = Some(format!("Can't run it: {e}"));
                }
            }
        }
    }

    /// The narrow bars at both edges that open and close panels.
    fn side_bars(&mut self, ui: &mut Ui) {
        let frame = Frame::new().inner_margin(Margin::same(5));
        Panel::left("left-bar").exact_size(40.0).resizable(false).frame(frame).show(ui, |ui| {
            let changed = self.git.as_ref().and_then(|g| g.status.as_ref()).map_or(0, |s| s.files.len());
            let changes = if changed == 0 { "Changes".into() } else { format!("Changes {changed}") };
            let mut entries = vec![(Left::Files, Icon::Files, "Project".to_owned())];
            if self.git.is_some() {
                entries.push((Left::Changes, Icon::Branch, changes));
            }
            for (left, icon, name) in entries {
                let on = self.left == Some(left);
                if icons::button(ui, icon, &name, on, theme::muted()).clicked() {
                    self.left = (!on).then_some(left);
                }
                if left == Left::Files {
                    let gear = icons::button(ui, Icon::Settings, "Settings", false, theme::muted());
                    if gear.clicked() {
                        self.open_settings();
                    }
                    let on = self.marketplace.is_some();
                    if icons::button(ui, Icon::Plugin, "Plugins", on, theme::muted()).clicked() {
                        self.marketplace = Some(Marketplace::new());
                    }
                    let on = self.search.open;
                    let name = keys::hint("Search in all files", Item::SearchProject);
                    if icons::button(ui, Icon::Search, &name, on, theme::muted()).clicked() {
                        self.open_search();
                    }
                }
            }
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                for (dock, icon, name) in Dock::ALL.into_iter().rev() {
                    if dock == Dock::Usages && self.usages.is_none() {
                        continue;
                    }
                    let on = self.dock == Some(dock);
                    if icons::button(ui, icon, name, on, theme::muted()).clicked() {
                        self.dock = (!on).then_some(dock);
                        self.focus_terminal = self.dock == Some(Dock::Terminal);
                    }
                }
            });
        });
        Panel::right("right-bar").exact_size(40.0).resizable(false).frame(frame).show(ui, |ui| {
            if icons::button(ui, Icon::Assistant, "Ask AI", self.assistant.open, theme::muted()).clicked() {
                self.toggle_assistant();
            }
            if let Some(gradle) = &mut self.gradle {
                if icons::button(ui, Icon::Build, gradle.name, gradle.open, theme::muted()).clicked() {
                    gradle.open = !gradle.open;
                    self.assistant.open &= !gradle.open;
                }
            }
        });
    }

    /// Where the open file is, for the bar at the bottom.
    fn breadcrumbs(&self, ui: &mut Ui, doc: &Document) {
        let inside = doc.path.strip_prefix(&self.root.path).unwrap_or(&doc.path);
        ui.spacing_mut().item_spacing.x = 5.0;
        let mut parts: Vec<String> =
            inside.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        let files = parts.len();
        parts.extend(doc.place());
        let skipped = parts.len().saturating_sub(7);
        for (i, part) in parts.iter().enumerate().skip(skipped) {
            if i > skipped {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(6.0, 12.0), egui::Sense::hover());
                let stroke = egui::Stroke::new(1.0, theme::muted());
                let tip = rect.center() + egui::vec2(1.5, 0.0);
                for y in [-3.0, 3.0] {
                    ui.painter().line_segment([tip + egui::vec2(-3.0, y), tip], stroke);
                }
            }
            let color = if i >= files { theme::text() } else { theme::muted() };
            ui.label(RichText::new(part).small().color(color));
        }
        ui.add_space(12.0);
    }

    #[cfg(test)]
    pub(crate) fn hint_info(&self) -> Option<&crate::engine::Info> {
        self.hint.as_ref()?.info.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn popup_is_open(&self) -> bool {
        self.popup.is_some()
    }

    #[cfg(test)]
    pub(crate) fn active_text(&self) -> String {
        self.docs[self.active].buffer.rope().to_string()
    }

    #[cfg(test)]
    pub(crate) fn active_is_checked(&self) -> bool {
        self.docs.get(self.active).is_some_and(Document::is_checked)
    }

    /// Starts the terminal if it isn't there yet.
    pub(crate) fn open_terminal(&mut self, ctx: &egui::Context) {
        if self.terminal.is_none() && self.terminal_problem.is_none() {
            let ctx = ctx.clone();
            match Terminal::start(&self.root.path, &self.settings.shell, self.settings.terminal_lines, move || ctx.request_repaint()) {
                Ok(terminal) => self.terminal = Some(terminal),
                Err(e) => self.terminal_problem = Some(e),
            }
        }
    }

    fn show_terminal(&mut self, ui: &mut Ui) {
        self.open_terminal(ui.ctx());
        let ended = self.terminal.as_ref().is_some_and(|t| t.ended);
        if ended || self.terminal_problem.is_some() {
            ui.horizontal(|ui| {
                let text = self.terminal_problem.as_deref().unwrap_or("The shell has ended.");
                ui.colored_label(theme::muted(), text);
                if ui.button("Start again").clicked() {
                    self.terminal = None;
                    self.terminal_problem = None;
                    self.focus_terminal = true;
                }
            });
        }
        if let Some(terminal) = &mut self.terminal {
            terminal.show(ui, std::mem::take(&mut self.focus_terminal), self.settings.terminal_size);
        }
    }

    fn show_dock(&mut self, ui: &mut Ui) {
        let Some(dock) = self.dock else { return };
        if dock == Dock::Terminal {
            let open = Panel::bottom("dock")
                .resizable(true)
                .default_size(230.0)
                .min_size(120.0)
                .frame(theme::pane(theme::panel(), Margin::symmetric(10, 4)))
                .show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    let open = dock::header(ui, dock, 0);
                    self.show_terminal(ui);
                    open
                })
                .inner;
            self.dock = open.then_some(dock);
            return;
        }
        let Some(runner) = &mut self.runner else { return };
        let (mut other_frame, mut again, mut usage) = (false, false, None);
        let none = Kinds::new();
        let kinds = if self.libraries.needs_gradle { &none } else { &self.kinds };
        let (open, place) = Panel::bottom("dock")
            .resizable(true)
            .default_size(230.0)
            .min_size(120.0)
            
                .frame(theme::pane(theme::panel(), Margin::symmetric(10, 4)))
            .show(ui, |ui| {
                // Short content must not shrink the panel for the others.
                ui.set_min_size(ui.available_size());
                let open = dock::header(ui, dock, runner.problems.len());
                let place = match dock {
                    Dock::Terminal => None,
                    Dock::Usages => {
                        let usages = self.usages.as_mut();
                        usage = usages.and_then(|u| u.show(ui, &self.root.path, kinds));
                        None
                    }
                    Dock::Console => match dock::console(ui, runner, &mut self.console_input, self.settings.console_size) {
                        dock::Action::None => None,
                        dock::Action::Open(place) => Some(place),
                        dock::Action::Ask => {
                            let attached = Attached { title: format!("Output of {}", runner.name.as_deref().unwrap_or("the program")), text: Some(runner.text(400)) };
                            self.assistant.wish(Wish::Ask, attached);
                            None
                        }
                        dock::Action::Again => {
                            again = true;
                            None
                        }
                    },
                    Dock::Problems => dock::problems(ui, runner),
                    Dock::Debugger => {
                        match &mut self.debug {
                            Some(session) => other_frame = session.show(ui),
                            None => {
                                let text = "Nothing is being debugged. Click next to a line number to set a breakpoint, then choose Debug.";
                                ui.add(egui::Label::new(RichText::new(text).color(theme::muted())).wrap());
                            }
                        }
                        None
                    }
                };
                (open, place)
            })
            .inner;
        self.dock = open.then_some(dock);
        if other_frame {
            self.show_frame();
        }
        if again {
            self.run_again();
        }
        if let Some(row) = usage {
            if let Some(doc) = self.docs.get(self.active) {
                self.visited.push((doc.path.clone(), doc.head));
                self.ahead.clear();
            }
            self.open(&row.path);
            if let Some(doc) = self.docs.get_mut(self.active).filter(|d| d.path == row.path) {
                doc.go_to(row.line, row.col, row.len);
                doc.mark_found(doc.selection());
                self.focus_editor_next = true;
            }
        }
        if let Some((path, line, column)) = place {
            let (line, col) = (line.saturating_sub(1), column.saturating_sub(1));
            self.open(&path);
            if let Some(doc) = self.docs.get_mut(self.active).filter(|d| d.path == path) {
                doc.go_to(line, col, 0);
            }
        }
    }

    fn open_search(&mut self) {
        let selected = self.docs.get(self.active).map(Document::selected_text);
        self.search.open(selected.unwrap_or_default());
    }

    /// Without the open file, as somebody who is there looks for another one.
    fn recent_names(&self) -> Vec<String> {
        let active = self.docs.get(self.active).map(|d| &d.path);
        let others = self.recent.iter().filter(|p| Some(*p) != active && p.is_file());
        others.filter_map(|p| Some(p.strip_prefix(&self.root.path).ok()?.to_string_lossy().into_owned())).collect()
    }

    fn symbols(&self) -> Vec<Symbol> {
        let all = self.docs.get(self.active).map_or_else(Vec::new, Document::structure);
        all.into_iter().map(|(text, kind, depth, at)| Symbol { text, kind, depth, at }).collect()
    }

    fn open_finder(&mut self, start: &str, ctx: &egui::Context) {
        self.palette = Some(Palette::new(&self.root.path, self.recent_names(), self.symbols(), start, ctx));
    }

    fn format(&mut self) {
        let Some(doc) = self.docs.get_mut(self.active) else { return };
        self.message = if !doc.is_java() || doc.is_read_only() {
            Some("Only Java files of the project can be formatted so far".into())
        } else if !doc.errors().is_empty() {
            Some("Can't format code with syntax errors".into())
        } else {
            doc.format();
            None
        };
    }

    /// Opens what was open last time in this project.
    pub fn restore_files(&mut self) {
        if !self.settings.restore_files {
            return;
        }
        let session = session::load(&self.root.path);
        for (file, line, column) in &session.files {
            self.open(&self.root.path.join(file));
            if let Some(doc) = self.docs.get_mut(self.active) {
                let at = doc.position(*line, *column);
                doc.jump_to(at);
            }
        }
        if session.active < self.docs.len() {
            self.active = session.active;
        }
        self.remembered = Some(self.session());
    }

    fn session(&self) -> session::Session {
        let inside = |d: &Document| Some(d.path.strip_prefix(&self.root.path).ok()?.to_owned());
        let files: Vec<_> = self
            .docs
            .iter()
            .filter(|d| d.library.is_none())
            .filter_map(|d| {
                let (line, column) = d.buffer.line_col(d.head);
                Some((inside(d)?, line, column))
            })
            .collect();
        let active = self.docs.get(self.active).and_then(inside);
        let active = files.iter().position(|f| Some(&f.0) == active.as_ref()).unwrap_or(0);
        session::Session { files, active }
    }

    /// Writes it when other files are open, and with `now` also if only the
    /// cursor moved.
    fn remember_files(&mut self, now: bool) {
        let session = self.session();
        let names = |s: &session::Session| (s.files.iter().map(|f| f.0.clone()).collect::<Vec<_>>(), s.active);
        let same = match &self.remembered {
            Some(old) if now => *old == session,
            Some(old) => names(old) == names(&session),
            None => session.files.is_empty(),
        };
        if !same {
            session::save(&self.root.path, &session);
            self.remembered = Some(session);
        }
    }

    fn open_palette(&mut self, ui: &Ui) {
        self.palette = Some(Palette::new(&self.root.path, self.recent_names(), self.symbols(), "", ui.ctx()));
    }

    fn top_bar(&mut self, ui: &mut Ui) {
        let size = egui::vec2(ui.available_width(), 30.0);
        let centered = egui::Layout::left_to_right(egui::Align::Center);
        ui.allocate_ui_with_layout(size, centered, |ui| {
            if let Some(item) = main_menu::main_menu(ui) {
                self.choose(item, ui.ctx());
            }
            let name = self.root.path.file_name().unwrap_or_default().to_string_lossy();
            match start::project_menu(ui, &name, &self.root.path) {
                Some(Chosen::Here(project)) => self.switch_project(project),
                Some(Chosen::NewWindow(project)) => self.open_window(&project),
                Some(Chosen::New) => self.choose(Item::NewProject, ui.ctx()),
                Some(Chosen::Open) => self.choose(Item::OpenProject, ui.ctx()),
                None => {}
            }
            match self.git.as_ref().and_then(|git| branches::menu(ui, git)) {
                Some(branches::Chosen::New) => self.choose(Item::NewBranch, ui.ctx()),
                Some(branches::Chosen::Switch(name)) => {
                    self.change_branch(name.clone(), move |repo| repo.switch(&name));
                }
                Some(branches::Chosen::Remote(name)) => {
                    let own = name.split_once('/').map_or(name.as_str(), |n| n.1).to_owned();
                    self.change_branch(own, move |repo| repo.switch_to_remote(&name));
                }
                None => {}
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.control.is_some() {
                    self.ai_access(ui);
                }
                ui.add_space(20.0);
                ui.spacing_mut().item_spacing.x = 4.0;
                self.run_controls(ui);
            });
        });
    }

    fn welcome(&mut self, ui: &mut Ui) {
        const WIDTH: f32 = 360.0;
        let (mut chosen, mut open) = (None, None);
        let recent = self.recent_names();
        let left = ((ui.available_width() - WIDTH) / 2.0).max(16.0);
        ui.add_space(ui.available_height() * 0.22);
        ui.horizontal(|ui| {
            ui.add_space(left);
            ui.vertical(|ui| {
                ui.set_width(WIDTH);
                ui.label(RichText::new("No file open").font(theme::strong(18.0)));
                ui.label(RichText::new("Pick one on the left, or start here.").color(theme::muted()));
                ui.add_space(10.0);
                ui.spacing_mut().item_spacing.y = 2.0;
                for (item, name) in [
                    (Item::GoToFile, "Find a file or something to do"),
                    (Item::SearchProject, "Search the project"),
                    (Item::NewFile, "New file"),
                    (Item::Settings, "Settings"),
                ] {
                    if line_button(ui, name, &keys::text(item)) {
                        chosen = Some(item);
                    }
                }
                if !recent.is_empty() {
                    ui.add_space(12.0);
                    ui.label(RichText::new("Recent").small().color(theme::muted()));
                }
                for path in recent.iter().take(5) {
                    let name = path.rsplit('/').next().unwrap_or(path);
                    if line_button(ui, name, "") {
                        open = Some(self.root.path.join(path));
                    }
                }
            });
        });
        if let Some(item) = chosen {
            self.choose(item, ui.ctx());
        }
        if let Some(path) = open {
            self.open(&path);
        }
    }

    fn tabs(&mut self, ui: &mut Ui) {
        const HEIGHT: f32 = 36.0;
        let (mut close, mut open, mut action, mut dragged) = (None, None, None, None);
        let mut places: Vec<egui::Rect> = Vec::new();
        let shown_id = egui::Id::unique("shown-tab");
        let active = self.docs.get(self.active).map(|d| d.path.clone());
        let changed = ui.data(|d| d.get_temp::<Option<PathBuf>>(shown_id)) != Some(active.clone());
        ui.data_mut(|d| d.insert_temp(shown_id, active));
        ScrollArea::horizontal().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (i, doc) in self.docs.iter().enumerate() {
                    let on = i == self.active;
                    let title = doc.title();
                    let color = if on { theme::text() } else { theme::muted() };
                    let font = egui::FontId::proportional(13.0);
                    let text = ui.painter().layout_no_wrap(title.clone(), font, color);
                    let size = egui::vec2(text.size().x + 70.0, HEIGHT);
                    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                    // Named after the file, so a tab can be dragged to another place.
                    let id = ui.scope_id().with(("tab", &doc.path));
                    let tab = ui.interact(rect, id, egui::Sense::click_and_drag());
                    places.push(rect);
                    if on && changed {
                        tab.scroll_to_me(None);
                    }
                    tab.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Tab, true, format!("{title} tab"))
                    });
                    let spot = egui::pos2(rect.right() - 19.0, rect.center().y);
                    let area = egui::Rect::from_center_size(spot, egui::Vec2::splat(20.0));
                    let cross = ui.interact(area, tab.id.with("close"), egui::Sense::click());
                    cross.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Close {title}"))
                    });
                    let over = tab.hovered() || cross.hovered();
                    if !on {
                        ui.painter().rect_filled(rect, 0.0, theme::fade(ui, &tab));
                    }
                    if tab.dragged() {
                        ui.painter().rect_filled(rect, 0.0, theme::raised());
                        dragged = ui.input(|i| i.pointer.hover_pos()).map(|p| (i, p.x));
                    }
                    let in_project = doc.library.is_none();
                    tab.context_menu(|ui| {
                        ui.set_min_width(180.0);
                        for (name, what, on) in [
                            ("Close", TabAction::Close, true),
                            ("Close others", TabAction::CloseOthers, self.docs.len() > 1),
                            ("Close all", TabAction::CloseAll, true),
                            ("Copy path", TabAction::CopyPath, in_project),
                            ("Show in project tree", TabAction::ShowInTree, in_project),
                            ("Rename file", TabAction::Rename, in_project),
                            ("Ask AI", TabAction::Ask, in_project),
                        ] {
                            if matches!(what, TabAction::CopyPath) {
                                ui.separator();
                            }
                            if ui.add_enabled(on, egui::Button::new(name)).clicked() {
                                action = Some((i, what));
                                ui.close();
                            }
                        }
                    });
                    let y = rect.center().y;
                    let loaded = !self.libraries.needs_gradle;
                    let kinds = if loaded { &self.kinds } else { &self.no_kinds };
                    let icon = match doc.library.is_some() {
                        true => Icon::Class,
                        false => icon_of(&doc.path, kinds),
                    };
                    icon.paint(ui.painter(), egui::pos2(rect.left() + 20.0, y), 16.0, icon.color());
                    let at = egui::pos2(rect.left() + 34.0, y - text.size().y / 2.0);
                    ui.painter().galley(at, text, color);
                    if cross.hovered() {
                        ui.painter().rect_filled(area, 4.0, theme::raised());
                    }
                    if doc.buffer.is_modified() && !over {
                        ui.painter().circle_filled(spot, 3.5, theme::muted());
                    } else if on || over {
                        Icon::Close.paint(ui.painter(), spot, 12.0, theme::muted());
                    }
                    if on {
                        let line = egui::Stroke::new(2.0, theme::accent());
                        ui.painter().hline(rect.x_range(), rect.bottom() - 1.0, line);
                    }
                    if cross.clicked() || tab.middle_clicked() {
                        close = Some(i);
                    } else if tab.clicked() || tab.drag_started() {
                        open = Some(i);
                    }
                    if in_project {
                        let inside = doc.path.strip_prefix(&self.root.path).unwrap_or(&doc.path);
                        tab.on_hover_text(inside.to_string_lossy());
                    }
                }
            });
        });
        if let Some((from, x)) = dragged {
            let others = places.iter().enumerate().filter(|(i, _)| *i != from);
            let to = others.filter(|(_, r)| r.center().x < x).count();
            if to != from {
                let doc = self.docs.remove(from);
                self.docs.insert(to, doc);
                self.active = to;
            }
        }
        if let Some((i, what)) = action {
            self.do_with_tab(i, what, ui.ctx());
        }
        if let Some(i) = open {
            self.active = i;
            self.focus_editor = true;
        }
        if let Some(i) = close {
            self.request_close(i);
        }
    }

    fn do_with_tab(&mut self, index: usize, action: TabAction, ctx: &egui::Context) {
        let path = self.docs[index].path.clone();
        match action {
            TabAction::Close => self.request_close(index),
            TabAction::CloseOthers | TabAction::CloseAll => {
                for i in (0..self.docs.len()).rev() {
                    let keep = matches!(action, TabAction::CloseOthers) && self.docs[i].path == path;
                    let doc = &self.docs[i];
                    // Unsaved files stay open, so nothing is lost.
                    let saved = !doc.buffer.is_modified() || self.settings.auto_save && self.save_quietly(i);
                    if !keep && saved {
                        self.close(i);
                    }
                }
                self.active = self.docs.iter().position(|d| d.path == path).unwrap_or(0);
            }
            TabAction::Ask => self.ask_about(&path),
            TabAction::CopyPath => ctx.copy_text(path.to_string_lossy().into_owned()),
            TabAction::ShowInTree => {
                self.left = Some(Left::Files);
                self.active = index;
                self.root.reveal(&path);
                project_tree::follow(ctx);
            }
            TabAction::Rename => {
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                self.rename = Some(rename::Dialog::new(name, Some(path)));
            }
        }
    }

    /// What runs in the background, at the right end of the status bar.
    fn progress(&self, ui: &mut Ui) {
        let text = match (&self.decompiling, self.gradle_running) {
            (Some(name), _) => format!("Decompiling {name}.class"),
            (None, Some(since)) => {
                format!("{}: reading the project, {} s", self.tool_name(), since.elapsed().as_secs())
            }
            (None, None) => return,
        };
        let bar = egui::ProgressBar::new(1.0)
            .desired_width(120.0)
            .desired_height(4.0)
            .fill(theme::accent())
            .animate(true);
        ui.add(bar);
        ui.label(RichText::new(text).small().color(theme::muted()));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
    }

    fn status(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let Some(doc) = self.docs.get(self.active) else {
                let message = self.message.as_deref().filter(|m| notice::is_routine(m));
                ui.label(RichText::new(message.unwrap_or("")).small());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| self.progress(ui));
                return;
            };
            if self.settings.breadcrumbs {
                self.breadcrumbs(ui, doc);
            }
            let problem = doc.errors().first().map(|e| {
                let rope = doc.buffer.rope();
                let line = rope.byte_to_line(e.range.start.min(rope.len_bytes())) + 1;
                // The checks know more, but need a moment.
                let known = doc.findings().iter().find(|f| f.kind == inspection::Kind::Error);
                match known {
                    Some(f) => format!("Line {}: {}", doc.buffer.line_col(f.range.start.min(rope.len_chars())).0 + 1, f.message),
                    None => format!("Line {line}: {}", e.message),
                }
            });
            match problem {
                Some(p) => {
                    let label = ui.label(RichText::new(&p).small().color(theme::error()));
                    if ui.small_button("Ask AI").clicked() {
                        self.assistant.suggest(format!("Why do I get this error? {p}"));
                    }
                    label
                }
                None => {
                    let message = self.message.as_deref().filter(|m| notice::is_routine(m)).unwrap_or("");
                    let label = ui.label(RichText::new(message).small().color(theme::muted()));
                    label
                }
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (line, col) = doc.buffer.line_col(doc.head);
                let ending = match doc.buffer.line_ending() {
                    featherite_text::LineEnding::Lf => "LF",
                    featherite_text::LineEnding::CrLf => "CRLF",
                };
                let text = match &doc.picture {
                    Some(picture) => picture.summary(),
                    None => format!("{}:{}   {ending}   UTF-8", line + 1, col + 1),
                };
                ui.label(RichText::new(text).small().color(theme::muted()));
                ui.add_space(12.0);
                self.progress(ui);
            });
        });
    }

    fn unsaved_dialog(&mut self, ui: &Ui) {
        let Some(pending) = &self.pending else { return };
        let names: Vec<String> = match pending {
            Pending::CloseTab(i) => vec![self.docs[*i].title()],
            Pending::Quit | Pending::Switch(_) => {
                self.docs.iter().filter(|d| d.buffer.is_modified()).map(Document::title).collect()
            }
        };
        let (mut save, mut discard, mut cancel) = (false, false, false);
        egui::Modal::new(egui::Id::unique("unsaved")).frame(theme::dialog(ui)).show(ui.ctx(), |ui| {
            ui.heading("Save your changes?");
            ui.label(names.join(", "));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                save = theme::primary(ui, true, "Save").clicked();
                discard = ui.button("Don't save").clicked();
                cancel = ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape));
            });
        });
        if cancel {
            self.pending = None;
        } else if save || discard {
            match self.pending.take().unwrap() {
                Pending::CloseTab(i) => {
                    if discard || self.save(i) {
                        self.close(i);
                    }
                }
                pending => {
                    let saved = discard
                        || (0..self.docs.len())
                            .all(|i| !self.docs[i].buffer.is_modified() || self.save(i));
                    if let Pending::Switch(project) = pending {
                        self.switch_to = Some(project).filter(|_| saved);
                    } else if saved {
                        self.quitting = true;
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        ui.painter().rect_filled(ui.max_rect(), 0.0, theme::canvas());
        if self.engine.is_none() {
            let ctx = ui.ctx().clone();
            let wake = move || ctx.request_repaint();
            self.engine =
                Some(Engine::start(self.root.path.clone(), self.libraries.clone(), wake));
            self.send_snippets();
        }
        if self.ctx.is_none() {
            let time = crate::STARTED.elapsed().as_millis();
            featherite_control::log::write("info", &format!("First picture after {time} ms"));
        }
        self.ctx.get_or_insert_with(|| ui.ctx().clone());
        // A dialog blocks the focus until the frame after it was closed.
        if ui.memory(|m| m.top_modal_layer().is_none()) {
            self.focus_editor |= std::mem::take(&mut self.focus_editor_next);
        }
        let runner = self.runner.get_or_insert_with(|| {
            let ctx = ui.ctx().clone();
            Runner::new(self.root.path.clone(), move || ctx.request_repaint())
        });
        if runner.poll() {
            let compile_errors = !runner.problems.is_empty();
            self.dock = Some(if compile_errors { Dock::Problems } else { Dock::Console });
        }
        self.poll_picking();
        self.poll_debugger(ui);
        self.poll_engine();
        self.poll_git(ui);
        // Ours can be changed, and egui would do it as well.
        ui.ctx().options_mut(|o| o.zoom_with_keyboard = false);
        let force_completion =
            keys::take(ui, |item| item == Item::Suggest).is_some() || std::mem::take(&mut self.wants_suggestions);
        let blocked = self.pending.is_some() || self.palette.is_some();
        if let Some(popup) = self.popup.as_mut().filter(|_| !blocked) {
            let action = popup.keys(ui, &self.settings);
            self.popup_action(action);
        }
        if let Some(fixes) = self.fixes.as_mut().filter(|_| !blocked) {
            let action = fixes.keys(ui);
            self.fix_action(action);
        }
        if self.parameters.is_some() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            self.parameters = None;
        }
        self.shortcuts(ui);
        // The buttons at the side of the mouse, as in a browser.
        let side = |button| ui.input(|i| i.pointer.button_pressed(button));
        if !self.has_dialog() {
            if side(egui::PointerButton::Extra1) {
                self.travel(true);
            } else if side(egui::PointerButton::Extra2) {
                self.travel(false);
            }
        }
        if ui.input(|i| i.viewport().close_requested()) {
            self.remember_files(true);
        }
        if self.settings.auto_save && ui.input(|i| i.viewport().close_requested()) {
            for i in 0..self.docs.len() {
                if self.docs[i].buffer.is_modified() {
                    self.save_quietly(i);
                }
            }
        }
        if ui.input(|i| i.viewport().close_requested())
            && !self.quitting
            && self.has_unsaved()
        {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.pending = Some(Pending::Quit);
        }

        Panel::top("top")
            
            .frame(Frame::new().inner_margin(Margin::symmetric(8, 5)))
            .show(ui, |ui| self.top_bar(ui));
        Panel::bottom("status")
            
            .frame(Frame::new().inner_margin(Margin::symmetric(12, 4)))
            .show(ui, |ui| self.status(ui));
        self.side_bars(ui);
        self.show_dock(ui);
        let active = self.docs.get(self.active).map(|d| d.path.clone());
        if active != self.followed {
            // Another tab or file was opened, which is a step as well.
            if let Some(last) = self.last_place.take().filter(|_| !self.travelling) {
                if self.visited.last().is_none_or(|v| v.0 != last.0) {
                    self.visited.push(last);
                    self.ahead.clear();
                }
            }
            self.followed.clone_from(&active);
            self.marked_folder = None;
            if let Some(path) = active.as_ref().filter(|_| self.settings.follow_file) {
                self.root.reveal(path);
                project_tree::follow(ui.ctx());
            }
        }
        if std::mem::take(&mut self.follow_mark) {
            project_tree::follow(ui.ctx());
        }
        let active = self.marked_folder.clone().or(active);
        self.travelling = false;
        self.last_place = self.docs.get(self.active).map(|d| (d.path.clone(), d.head));
        let clicked = self.left.and_then(|_| Panel::left("project")
            .default_size(330.0)
                .min_size(200.0)
            
                .frame(theme::pane(theme::panel(), Margin::symmetric(8, 4)))
            .show(ui, |ui| {
                let changes = self.left == Some(Left::Changes);
                let title = if changes { "Changes" } else { "Project" };
                let mut create = false;
                let open = dock::title(ui, title, |ui| {
                    create = !changes && new_file::plus(ui);
                });
                if !open {
                    self.left = None;
                }
                if create {
                    self.new_file = Some(NewFile::new(self.current_folder(), None));
                }
                if let Some(git) = self.git.as_mut().filter(|_| changes) {
                    return self.changes.show(ui, git).map(project_tree::Action::Open);
                }
                let loaded = !self.libraries.needs_gradle;
                let kinds = if loaded { &self.kinds } else { &self.no_kinds };
                if let Some(found) = self.project_search.show(ui, &self.root.path, kinds) {
                    return found.map(project_tree::Action::Open);
                }
                ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let context = project_tree::Context {
                            active: active.as_deref(),
                            kinds,
                            configs: self.runner.as_ref().map_or(&[], |r| &r.configs),
                            can_paste: self.copied.is_some(),
                        };
                        let clicked = self.root.show(ui, 0, &context);
                        let doc = self.docs.get(self.active);
                        let class = doc.and_then(|d| d.library.as_ref()).map(|l| l.name.as_str());
                        match (self.library_tree.show(ui, class), &self.engine) {
                            (Some(library_tree::Action::List(i)), Some(e)) => e.list_library(i),
                            (Some(library_tree::Action::Open(name)), Some(e)) => e.open_class(name),
                            _ => {}
                        }
                        clicked
                    })
                    .inner
            })
            .inner);
        match clicked {
            Some(project_tree::Action::Open(path)) => self.open(&path),
            Some(project_tree::Action::New(folder, kind)) => {
                self.new_file = Some(NewFile::new(folder, kind));
            }
            Some(project_tree::Action::Rename(path)) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                self.rename = Some(rename::Dialog::new(name, Some(path)));
            }
            Some(project_tree::Action::Ask(path)) => self.ask_about(&path),
            Some(project_tree::Action::Delete(path)) => self.delete = Some(Delete(path)),
            Some(project_tree::Action::Run(index)) => {
                if let Err(e) = self.run(|runner, jars| runner.start(index, jars, None)) {
                    self.message = Some(format!("Can't run it: {e}"));
                }
            }
            Some(project_tree::Action::Copy(path)) => self.copied = Some(path),
            Some(project_tree::Action::Paste(folder)) => {
                if let Some(path) = self.copied.clone() {
                    self.copy_file(&path, &folder);
                }
            }
            Some(project_tree::Action::Duplicate(path)) => {
                if let Some(folder) = path.parent() {
                    self.copy_file(&path, folder);
                }
            }
            Some(project_tree::Action::Terminal(folder)) => self.terminal_in(&folder, ui.ctx()),
            Some(project_tree::Action::Show(path)) => file_copy::show_in_file_manager(&path),
            None => {}
        }
        self.show_gradle(ui);
        self.assistant.poll();
        self.poll_compiler(ui.ctx());
        if self.assistant.open {
            let context = self.ai_context();
            let setup = Setup { access: self.access, model: self.settings.ai_model.clone(), effort: self.settings.ai_effort.clone() };
            let action = Panel::right("assistant")
                .resizable(true)
                .default_size(400.0)
                .min_size(300.0)
                .frame(theme::pane(theme::panel(), Margin::symmetric(10, 4)))
                .show(ui, |ui| self.assistant.show(ui, &context, &setup))
                .inner;
            if let Some(action) = action {
                self.chat_action(action, ui.ctx());
            }
        }
        CentralPanel::no_frame().frame(theme::pane(theme::editor(), 0)).show(ui, |ui| {
            let tool = self.tool_name();
            if self.libraries.needs_gradle && self.gradle_running.is_none() {
                Frame::new().fill(theme::raised()).inner_margin(Margin::symmetric(12, 7)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let hint = "Runs the project's build script. Only do this for projects you trust";
                            if ui.button(format!("Load {tool} project")).on_hover_text(hint).clicked() {
                                self.reload_gradle(ui.ctx());
                            }
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                let text = match &self.gradle_error {
                                    Some(e) => RichText::new(format!("{tool} could not load this project: {e}")).color(theme::error()),
                                    None => RichText::new(format!("The libraries of this {tool} project are not loaded yet.")),
                                };
                                let label = ui.add(egui::Label::new(text).truncate());
                                if let Some(e) = &self.gradle_error {
                                    label.on_hover_text(e);
                                }
                            });
                        });
                    });
                });
            }
            if self.docs.is_empty() {
                return self.welcome(ui);
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            let bar = Frame::new().fill(theme::panel()).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                self.tabs(ui);
            });
            let edge = bar.response.rect;
            let line = egui::Stroke::new(1.0, theme::border());
            ui.painter().hline(edge.x_range(), edge.bottom(), line);
            if let Some(name) = &self.decompiling {
                let frame = Frame::new().fill(theme::raised()).inner_margin(Margin::symmetric(12, 7));
                frame.show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(format!("Decompiling {name}.class"));
                });
            }
            self.library_note(ui);
            self.conflict_bar(ui);
            let stopped = self.stopped_at();
            if let Some(picture) = self.docs.get_mut(self.active).and_then(|d| d.picture.as_mut()) {
                return picture.show(ui);
            }
            if let Some(doc) = self.docs.get_mut(self.active) {
                self.focus_editor |= self.find.show(ui, doc);
                if std::mem::take(&mut self.focus_editor) {
                    editor::focus(ui, doc);
                }
                let breakpoints = self.breakpoints.entry(doc.path.clone()).or_default();
                let stopped = stopped.filter(|(path, _)| *path == doc.path).map(|(_, line)| line);
                let before = doc.buffer.len_lines();
                let mut action = inspection::Action::None;
                if self.show_findings {
                    action = Panel::bottom("findings")
                        .resizable(true)
                        .default_size(260.0)
                        .min_size(80.0)
                        .frame(theme::pane(theme::panel(), Margin::symmetric(10, 4)))
                        .show(ui, |ui| {
                            ui.set_min_size(ui.available_size());
                            inspection::list(ui, doc)
                        })
                        .inner;
                }
                match action {
                    inspection::Action::None => {}
                    inspection::Action::Close => self.show_findings = false,
                    inspection::Action::Go(at) => {
                        doc.jump_to(at);
                        editor::focus(ui, doc);
                    }
                    inspection::Action::Fix(fix) => doc.apply_fix(&fix),
                    inspection::Action::Ask(question) => self.assistant.suggest(question),
                }
                let list_open = self.show_findings;
                let mut marks = editor::Marks { breakpoints, stopped, list_open };
                editor::show(ui, doc, &mut marks, &self.settings);
                // The counter took the focus, but typing should go on.
                self.focus_editor_next |= marks.list_open != list_open;
                self.show_findings = marks.list_open;
                let breakpoints = marks.breakpoints;
                let added = doc.buffer.len_lines() as isize - before as isize;
                debug::shift(breakpoints, doc.buffer.line_col(doc.head).0, added);
            }
        });
        if self.docs.get_mut(self.active).is_some_and(|d| std::mem::take(&mut d.wants_run)) {
            self.run_selected();
        }
        self.update_engine(force_completion);
        self.auto_save(ui);
        let caret = self.docs.get(self.active).and_then(|d| d.caret);
        if let (Some(popup), Some(caret)) = (&mut self.popup, caret) {
            let action = popup.show(ui, caret, &self.settings);
            self.popup_action(action);
        }
        let current = self.docs.get(self.active).map(|d| (&d.path, d.buffer.revision(), d.caret));
        if let (Some(fixes), Some((path, revision, Some(caret)))) = (&mut self.fixes, current) {
            let action = match fixes.path == *path && fixes.revision == revision {
                true => fixes.show(ui, caret),
                false => helpers::Action::Close,
            };
            self.fix_action(action);
        }
        let current = self.docs.get(self.active).map(|d| (&d.path, d.caret));
        if let (Some((file, _, Some(help))), Some((path, Some(caret)))) = (&self.parameters, current) {
            if file == path && !self.has_dialog() {
                helpers::parameters(ui, help, caret);
            }
        }
        self.remember_files(false);
        self.unsaved_dialog(ui);
        self.show_settings(ui);
        self.show_marketplace(ui);
        let kinds = if self.libraries.needs_gradle { &self.no_kinds } else { &self.kinds };
        let was_open = self.search.open;
        if let Some(hit) = self.search.show(ui, &self.root.path, kinds, &self.settings) {
            self.open(&hit.path);
            if let Some(doc) = self.docs.get_mut(self.active).filter(|d| d.path == hit.path) {
                doc.go_to(hit.line, hit.col, hit.len);
                doc.mark_found(doc.selection());
            }
        }
        self.show_file_dialogs(ui);
        self.focus_editor_next |= was_open && !self.search.open;
        self.show_hint(ui);
        self.show_notices(ui);
        // Typing goes on where it was before the dialog.
        let dialog = self.has_dialog();
        self.focus_editor_next |= std::mem::replace(&mut self.had_dialog, dialog) && !dialog;
        let kinds = if self.libraries.needs_gradle { &self.no_kinds } else { &self.kinds };
        match self.palette.as_mut().map(|p| p.show(ui, &self.root.path, kinds)) {
            Some(Action::Open(file)) => {
                self.palette = None;
                self.open(&self.root.path.join(file));
            }
            Some(Action::Jump(at)) => {
                self.palette = None;
                if let Some(doc) = self.docs.get_mut(self.active) {
                    self.visited.push((doc.path.clone(), doc.head));
                self.ahead.clear();
                    doc.jump_to(at);
                }
            }
            Some(Action::Line(line)) => {
                self.palette = None;
                if let Some(doc) = self.docs.get_mut(self.active) {
                    self.visited.push((doc.path.clone(), doc.head));
                self.ahead.clear();
                    doc.go_to(line - 1, 0, 0);
                }
            }
            Some(Action::Do(item)) => {
                self.palette = None;
                self.focus_editor = true;
                self.choose(item, ui.ctx());
            }
            Some(Action::Close) => {
                self.palette = None;
                self.focus_editor = true;
            }
            Some(Action::None) | None => {}
        }
    }
}
