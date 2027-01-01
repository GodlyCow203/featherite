use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
};

use eframe::egui::{self, CentralPanel, Frame, Key, Margin, Panel, RichText, ScrollArea, Ui};

use featherite_control::Server;
use featherite_debug::Step;

use crate::{
    assistant_panel::AssistantPanel,
    changes_panel::ChangesPanel,
    commands::{self, Access},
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
    main_menu::{self, Item},
    marketplace::Marketplace,
    new_file::{self, Delete, NewFile},
    new_project::{self, NewProject},
    plugins::{self, GradleAddition, Store, Values},
    libraries::Libraries,
    library_tree::{self, LibraryTree},
    palette::{Action, Palette},
    popup::{self, Popup},
    project_tree::{self, icon_of, Kinds, Node},
    runner::Runner,
    settings::Settings,
    settings_window::SettingsWindow,
    search_box::SearchBox,
    start,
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
    palette: Option<Palette>,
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
    pub(crate) settings: Settings,
    settings_window: Option<SettingsWindow>,
    pub(crate) plugins: Store,
    marketplace: Option<Marketplace>,
    new_file: Option<NewFile>,
    new_project: Option<NewProject>,
    delete: Option<Delete>,
    /// Internal names of the project's own classes, once they are known.
    classes: Option<Arc<HashSet<String>>>,
    pub(crate) breakpoints: Breakpoints,
    /// What the running debugger was told last.
    sent_breakpoints: Breakpoints,
    pub(crate) debug: Option<Session>,
    /// Values that an AI waits for.
    pub(crate) evaluations: Vec<commands::Evaluation>,
    libraries: Libraries,
    library_tree: LibraryTree,
    kinds: Kinds,
    /// Stays empty. Used until the project is loaded.
    no_kinds: Kinds,
    project_search: crate::project_search::ProjectSearch,
    /// Simple name of the library class that is being looked up.
    decompiling: Option<String>,
    /// The decompiler is being downloaded.
    installing: bool,
    /// Started with the first frame.
    engine: Option<Engine>,
    /// Since when Gradle reads the project.
    gradle_running: Option<std::time::Instant>,
    /// Why the project could not be loaded. Stays until the next try.
    gradle_error: Option<String>,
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
pub fn name_menu(menu: &egui::Response, name: String) {
    menu.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, &name));
}

impl App {
    pub fn new(root: PathBuf, files: &[PathBuf], libraries: Libraries) -> Self {
        let gradle = crate::libraries::is_gradle(&root).then(|| GradlePanel::new(&root));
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
            settings: Settings::default(),
            settings_window: None,
            plugins: Store::at(PathBuf::new()),
            marketplace: None,
            new_file: None,
            new_project: None,
            delete: None,
            classes: None,
            breakpoints: Breakpoints::new(),
            sent_breakpoints: Breakpoints::new(),
            debug: None,
            evaluations: Vec::new(),
            libraries,
            library_tree: LibraryTree::default(),
            kinds: Kinds::new(),
            no_kinds: Kinds::new(),
            project_search: Default::default(),
            installing: false,
            decompiling: None,
            engine: None,
            gradle_running: None,
            gradle_error: None,
            popup: None,
            control: None,
            access: Access::default(),
            assistant: AssistantPanel::default(),
            git: None,
            changes: ChangesPanel::default(),
            left: Some(Left::Files),
            visited: Vec::new(),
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
        } else {
            match Document::open(path) {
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
        self.root.reveal(path);
        self.focus_editor = true;
    }

    pub fn use_git(&mut self, ctx: &egui::Context) {
        let ctx = ctx.clone();
        self.git = Git::start(&self.root.path, move || ctx.request_repaint());
    }

    fn poll_git(&mut self, ui: &Ui) {
        let Some(git) = &mut self.git else { return };
        while let Some(news) = git.poll() {
            match news {
                News::Base(path, text) => {
                    if let Some(doc) = self.docs.iter_mut().find(|d| d.path == path) {
                        doc.set_base(text);
                    }
                }
                News::Changed => self.docs.iter_mut().for_each(Document::forget_base),
            }
        }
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
        commands::answer_evaluations(self);
        while let Some(call) = self.control.as_ref().and_then(Server::poll) {
            commands::answer_ai(self, call);
        }
    }

    /// What the assistant gets to know along with a question.
    fn ai_context(&self) -> featherite_ai::Context {
        let doc = self.docs.get(self.active);
        let selected = doc.map(Document::selected_text).filter(|s| !s.is_empty());
        let problems = doc.map_or_else(Vec::new, |d| {
            let rope = d.buffer.rope();
            let line = |byte: usize| rope.byte_to_line(byte.min(rope.len_bytes())) + 1;
            d.errors().iter().map(|e| format!("Line {}: {}", line(e.range.start), e.message)).collect()
        });
        featherite_ai::Context {
            project: self.root.path.clone(),
            file: doc.map(|d| d.path.clone()),
            line: doc.map(|d| d.buffer.line_col(d.head).0 + 1),
            selection: selected,
            problems,
        }
    }

    fn ai_access(&mut self, ui: &mut Ui) {
        let clients = self.control.as_ref().map_or(0, Server::clients);
        let connected = if clients > 0 { "An AI is connected now" } else { "No AI is connected" };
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
            doc.move_to(at.min(doc.buffer.len_chars()), false);
        }
    }

    fn show_library_class(&mut self, class: LibraryClass, text: &str, at: usize) {
        if let Some(doc) = self.docs.get(self.active) {
            self.visited.push((doc.path.clone(), doc.head));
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
        doc.move_to(at.min(doc.buffer.len_chars()), false);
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
        let Some(class) = self.docs.get(self.active).and_then(|d| d.library.as_ref()) else { return };
        let frame = Frame::new().fill(theme::raised()).inner_margin(Margin::symmetric(12, 7));
        let install = frame.show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_width(ui.available_width());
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
                        featherite_control::log::write("error", &format!("Gradle could not load the project: {e}"));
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
                        let wanted = |f: &inspection::Finding| match f.kind {
                            inspection::Kind::Error => true,
                            inspection::Kind::Warning => self.settings.warnings,
                            inspection::Kind::Typo => self.settings.spelling,
                        };
                        let findings = findings.into_iter().filter(wanted).collect();
                        doc.set_findings(revision, findings);
                    }
                }
                Reply::Usages(Some((name, rows))) => {
                    let mut usages = Usages::searching(name);
                    usages.rows = Some(rows);
                    self.usages = Some(usages);
                }
                Reply::Usages(None) => {
                    self.usages = None;
                    if self.dock == Some(Dock::Usages) {
                        self.dock = None;
                    }
                    self.message = Some("Put the cursor on a name to find its usages".into());
                }
                Reply::NotFound => self.message = Some("No declaration found".into()),
            }
        }
    }

    /// Tells the engine about edits, and asks it for what the user wants.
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
        if self.docs.get_mut(self.active).is_some_and(|d| std::mem::take(&mut d.wants_usages)) {
            self.find_usages();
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
        const PAUSE: std::time::Duration = std::time::Duration::from_millis(400);
        if edited {
            self.last_edit = std::time::Instant::now();
        }
        if doc.asked_check != Some(revision) {
            if revision == 0 || self.last_edit.elapsed() >= PAUSE {
                engine.check(&doc.path, rope, revision);
                doc.asked_check = Some(revision);
            } else if let Some(ctx) = &self.ctx {
                ctx.request_repaint_after(PAUSE);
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
        let starts = self.settings.suggest_while_typing && typed.is_some_and(|c| c == '.' || featherite_text::motion::is_ident(c));
        if force_completion || starts || (edited && in_word) {
            engine.complete(&doc.path, rope, doc.head, revision);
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
            if came_back && !doc.buffer.is_modified() && doc.changed_on_disk() {
                // A file that was deleted stays open as it was.
                let _ = doc.reload();
            }
            if !self.settings.auto_save || doc.conflict || !doc.buffer.is_modified() {
                continue;
            }
            if doc.has_settled(pause) || left || i != self.active {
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
            self.message = Some("Library classes can't be changed".into());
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
        let result = doc.save();
        self.message = Some(match &result {
            Ok(()) => format!("Saved {}", doc.title()),
            Err(e) => format!("Can't save {}: {e}", doc.title()),
        });
        if let (Ok(()), Some(git)) = (&result, &self.git) {
            git.refresh();
        }
        result.is_ok()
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
        if self.pending.is_some()
            || self.palette.is_some()
            || self.settings_window.is_some()
            || self.marketplace.is_some()
            || self.new_file.is_some()
            || self.new_project.is_some()
            || self.delete.is_some()
            || self.search.open
        {
            return;
        }
        // In the terminal, Ctrl+R and the like belong to the shell.
        if self.dock == Some(Dock::Terminal) && ui.memory(|m| m.has_focus(Terminal::id())) {
            return;
        }
        let shift = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        let (search, find, files) = ui.input_mut(|i| {
            (
                i.consume_key(shift, Key::F),
                i.consume_key(egui::Modifiers::COMMAND, Key::F),
                i.consume_key(egui::Modifiers::COMMAND, Key::P),
            )
        });
        let settings = egui::Modifiers::COMMAND | egui::Modifiers::ALT;
        if ui.input_mut(|i| i.consume_key(settings, Key::S)) {
            return self.open_settings();
        }
        if ui.input_mut(|i| i.consume_key(shift, Key::A)) {
            self.toggle_assistant();
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, Key::Insert)) {
            self.new_file = Some(NewFile::new(self.current_folder(), None));
            return;
        }
        if ui.input_mut(|i| i.consume_key(shift, Key::R)) {
            self.run_again();
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::R)) {
            self.run_selected();
        }
        if search {
            self.open_search();
        }
        if let Some(doc) = self.docs.get(self.active).filter(|_| find) {
            self.find.open(doc);
        }
        if files {
            self.open_palette(ui);
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, Key::F7)) {
            self.find_usages();
            return;
        }
        let (define, back) = ui.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, Key::F12)
                    || i.consume_key(egui::Modifiers::COMMAND, Key::B),
                i.consume_key(egui::Modifiers::ALT, Key::ArrowLeft),
            )
        });
        if let Some(doc) = self.docs.get_mut(self.active).filter(|_| define) {
            doc.wants_definition = true;
        }
        if back {
            self.go_back();
        }
        let (save, close, next) = ui.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::COMMAND, Key::S),
                i.consume_key(egui::Modifiers::COMMAND, Key::W),
                i.consume_key(egui::Modifiers::CTRL, Key::Tab),
            )
        });
        if save {
            self.save(self.active);
        }
        if close {
            self.request_close(self.active);
        }
        if next && !self.docs.is_empty() {
            self.active = (self.active + 1) % self.docs.len();
            self.focus_editor = true;
        }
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
        let (go, over, into, out) = ui.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, Key::F9),
                i.consume_key(egui::Modifiers::NONE, Key::F8),
                i.consume_key(egui::Modifiers::NONE, Key::F7),
                i.consume_key(egui::Modifiers::SHIFT, Key::F8),
            )
        });
        if go && session.stopped.is_some() {
            session.debugger.resume();
        }
        for (pressed, step) in [(over, Step::Over), (into, Step::Into), (out, Step::Out)] {
            if pressed {
                session.step(step);
            }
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
        if icons::button(ui, Icon::Run, "Run (Ctrl+R)", false, Icon::Run.color()).clicked() {
            self.run_selected();
        }
        let last = self.runner.as_ref().and_then(Runner::can_repeat);
        if let Some(name) = last.map(|n| format!("Rerun {n} (Ctrl+Shift+R)")) {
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

    fn choose(&mut self, item: Item, ctx: &egui::Context) {
        let doc = self.docs.get_mut(self.active);
        match item {
            Item::NewFile => self.new_file = Some(NewFile::new(self.current_folder(), None)),
            Item::NewProject => {
                self.new_project = Some(NewProject::new(plugins::templates(&self.plugins)));
            }
            Item::GoToFile => self.palette = Some(Palette::new(&self.root.path, ctx)),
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
                if let Some(doc) = doc {
                    self.find.open(doc);
                }
            }
            Item::Comment => doc.into_iter().for_each(Document::toggle_comment),
            Item::Duplicate => doc.into_iter().for_each(Document::duplicate),
            Item::Declaration => doc.into_iter().for_each(|d| d.wants_definition = true),
            Item::Usages => self.find_usages(),
            Item::Back => self.go_back(),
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
        }
    }

    fn go_back(&mut self) {
        if let Some((path, at)) = self.visited.pop() {
            self.go_to(&path, at);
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
    fn extend_build(&mut self, addition: &GradleAddition, values: &Values) -> Result<(), String> {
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
        let task = &addition.run;
        self.message = Some(format!("Added. Load the Gradle project, then run {task}"));
        Ok(())
    }

    fn show_marketplace(&mut self, ui: &Ui) {
        let Some(window) = &mut self.marketplace else { return };
        let (open, changed) = window.show(ui, &mut self.plugins);
        if changed {
            self.apply_rules();
            self.find_additions();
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
        let doc = self.docs.get(self.active).filter(|d| !d.is_read_only());
        let folder = doc.and_then(|d| d.path.parent()).filter(|p| p.starts_with(&self.root.path));
        folder.unwrap_or(&self.root.path).to_owned()
    }

    fn show_file_dialogs(&mut self, ui: &Ui) {
        let root = self.root.path.clone();
        match self.new_file.as_mut().map(|d| d.show(ui, &root)) {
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
                self.open_window(&folder);
            }
            Some(new_project::Action::Close) => self.new_project = None,
            Some(new_project::Action::None) | None => {}
        }
        if let Some(answer) = self.delete.as_ref().and_then(|d| d.show(ui)) {
            if let Some(Delete(path)) = self.delete.take().filter(|_| answer) {
                match new_file::trash(&path) {
                    Ok(()) => {
                        // Open tabs of it would bring the file back when saved.
                        while let Some(i) = self.docs.iter().position(|d| d.path.starts_with(&path)) {
                            self.close(i);
                        }
                        self.root.refresh();
                    }
                    Err(e) => self.message = Some(format!("Can't move it to the trash: {e}")),
                }
            }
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
        if self.settings != before {
            let checks = |s: &Settings| (s.warnings, s.spelling);
            if checks(&self.settings) != checks(&before) {
                self.docs.iter_mut().for_each(|d| d.asked_check = None);
            }
            theme::set(ui.ctx(), self.settings.theme);
            theme::set_ligatures(ui.ctx(), self.settings.ligatures);
            if let Some(scale) = self.settings.scale.filter(|s| Some(*s) != before.scale) {
                ui.ctx().set_zoom_factor(scale);
            }
            if let Err(e) = self.settings.save() {
                self.message = Some(format!("Can't save the settings: {e}"));
            }
        }
        if !open {
            self.settings_window = None;
            self.focus_editor = true;
        }
    }

    /// The right side has room for one panel.
    fn toggle_assistant(&mut self) {
        self.assistant.toggle();
        if let Some(gradle) = self.gradle.as_mut().filter(|_| self.assistant.open) {
            gradle.open = false;
        }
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
                    self.message = Some(format!("Can't run Gradle: {e}"));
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
                    let name = "Search in all files (Ctrl+Shift+F)";
                    if icons::button(ui, Icon::Search, name, on, theme::muted()).clicked() {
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
                if icons::button(ui, Icon::Build, "Gradle", gradle.open, theme::muted()).clicked() {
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
    pub(crate) fn popup_is_open(&self) -> bool {
        self.popup.is_some()
    }

    #[cfg(test)]
    pub(crate) fn active_is_checked(&self) -> bool {
        self.docs.get(self.active).is_some_and(Document::is_checked)
    }

    /// Starts the terminal if it isn't there yet.
    pub(crate) fn open_terminal(&mut self, ctx: &egui::Context) {
        if self.terminal.is_none() && self.terminal_problem.is_none() {
            let ctx = ctx.clone();
            match Terminal::start(&self.root.path, move || ctx.request_repaint()) {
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
            terminal.show(ui, std::mem::take(&mut self.focus_terminal));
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
                    Dock::Console => match dock::console(ui, runner, &mut self.console_input) {
                        dock::Action::None => None,
                        dock::Action::Open(place) => Some(place),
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

    fn open_palette(&mut self, ui: &Ui) {
        self.palette = Some(Palette::new(&self.root.path, ui.ctx()));
    }

    fn top_bar(&mut self, ui: &mut Ui) {
        let size = egui::vec2(ui.available_width(), 30.0);
        let centered = egui::Layout::left_to_right(egui::Align::Center);
        ui.allocate_ui_with_layout(size, centered, |ui| {
            if let Some(item) = main_menu::main_menu(ui) {
                self.choose(item, ui.ctx());
            }
            let name = self.root.path.file_name().unwrap_or_default().to_string_lossy();
            if let Some(project) = start::project_menu(ui, &name, &self.root.path) {
                self.open_window(&project);
            }
            if let Some(branch) = self.git.as_ref().and_then(|g| g.status.as_ref()?.branch.clone()) {
                icons::inline(ui, Icon::Branch);
                ui.label(branch);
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
        ui.add_space(ui.available_height() * 0.3);
        ui.vertical_centered(|ui| {
            ui.heading("No file open");
            ui.label(RichText::new("Pick one on the left, or find it by name.").color(theme::muted()));
            ui.add_space(6.0);
            if ui.button("Go to file").on_hover_text("Ctrl+P").clicked() {
                self.open_palette(ui);
            }
        });
    }

    fn tabs(&mut self, ui: &mut Ui) {
        const HEIGHT: f32 = 36.0;
        let (mut close, mut open) = (None, None);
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
                    let (rect, tab) = ui.allocate_exact_size(size, egui::Sense::click());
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
                    if over && !on {
                        ui.painter().rect_filled(rect, 0.0, theme::hover());
                    }
                    let y = rect.center().y;
                    let loaded = !self.libraries.needs_gradle;
                    let kinds = if loaded { &self.kinds } else { &self.no_kinds };
                    let icon = match doc.is_read_only() {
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
                    } else if tab.clicked() {
                        open = Some(i);
                    }
                }
            });
        });
        if let Some(i) = open {
            self.active = i;
            self.focus_editor = true;
        }
        if let Some(i) = close {
            self.request_close(i);
        }
    }

    /// What runs in the background, at the right end of the status bar.
    fn progress(&self, ui: &mut Ui) {
        let text = match (&self.decompiling, self.gradle_running) {
            (Some(name), _) => format!("Decompiling {name}.class"),
            (None, Some(since)) => {
                format!("Gradle: reading the project, {} s", since.elapsed().as_secs())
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
                ui.label(RichText::new(self.message.as_deref().unwrap_or("")).small());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| self.progress(ui));
                return;
            };
            if self.settings.breadcrumbs {
                self.breadcrumbs(ui, doc);
            }
            let problem = doc.errors().first().map(|e| {
                let rope = doc.buffer.rope();
                let line = rope.byte_to_line(e.range.start.min(rope.len_bytes())) + 1;
                format!("Line {line}: {}", e.message)
            });
            match problem {
                Some(p) => {
                    let label = ui.label(RichText::new(&p).small().color(theme::error()));
                    if ui.small_button("Ask AI").clicked() {
                        self.assistant.suggest(format!("Why do I get this error? {p}"));
                    }
                    label
                }
                None => ui.label(
                    RichText::new(self.message.as_deref().unwrap_or("")).small().color(theme::muted()),
                ),
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (line, col) = doc.buffer.line_col(doc.head);
                let ending = match doc.buffer.line_ending() {
                    featherite_text::LineEnding::Lf => "LF",
                    featherite_text::LineEnding::CrLf => "CRLF",
                };
                let text = format!("{}:{}   {ending}   UTF-8", line + 1, col + 1);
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
            Pending::Quit => {
                self.docs.iter().filter(|d| d.buffer.is_modified()).map(Document::title).collect()
            }
        };
        let (mut save, mut discard, mut cancel) = (false, false, false);
        egui::Modal::new(egui::Id::unique("unsaved")).show(ui.ctx(), |ui| {
            ui.heading("Save your changes?");
            ui.label(names.join(", "));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                save = ui.button("Save").clicked();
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
                Pending::Quit => {
                    let saved = discard
                        || (0..self.docs.len())
                            .all(|i| !self.docs[i].buffer.is_modified() || self.save(i));
                    if saved {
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
        }
        self.ctx.get_or_insert_with(|| ui.ctx().clone());
        self.focus_editor |= std::mem::take(&mut self.focus_editor_next);
        let runner = self.runner.get_or_insert_with(|| {
            let ctx = ui.ctx().clone();
            Runner::new(self.root.path.clone(), move || ctx.request_repaint())
        });
        if runner.poll() {
            let compile_errors = !runner.problems.is_empty();
            self.dock = Some(if compile_errors { Dock::Problems } else { Dock::Console });
        }
        self.poll_debugger(ui);
        self.poll_engine();
        self.poll_git(ui);
        let force_completion =
            ui.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, Key::Space));
        let blocked = self.pending.is_some() || self.palette.is_some();
        if let Some(popup) = self.popup.as_mut().filter(|_| !blocked) {
            let action = popup.keys(ui);
            self.popup_action(action);
        }
        self.shortcuts(ui);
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
                        let clicked = self.root.show(ui, 0, active.as_deref(), kinds);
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
            Some(project_tree::Action::Delete(path)) => self.delete = Some(Delete(path)),
            None => {}
        }
        self.show_gradle(ui);
        self.assistant.poll();
        if self.assistant.open {
            let (context, access) = (self.ai_context(), self.access);
            Panel::right("assistant")
                .resizable(true)
                .default_size(380.0)
                .min_size(280.0)
                
                .frame(theme::pane(theme::panel(), Margin::symmetric(10, 4)))
                .show(ui, |ui| self.assistant.show(ui, &context, access));
        }
        CentralPanel::no_frame().frame(theme::pane(theme::editor(), 0)).show(ui, |ui| {
            if self.libraries.needs_gradle && self.gradle_running.is_none() {
                Frame::new().fill(theme::raised()).inner_margin(Margin::symmetric(12, 7)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let hint = "Runs the project's build script. Only do this for projects you trust";
                            if ui.button("Load Gradle project").on_hover_text(hint).clicked() {
                                self.reload_gradle(ui.ctx());
                            }
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                let text = match &self.gradle_error {
                                    Some(e) => RichText::new(format!("Gradle could not load this project: {e}")).color(theme::error()),
                                    None => RichText::new("The libraries of this Gradle project are not loaded yet."),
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
                        .default_size(190.0)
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
                        doc.move_to(at, false);
                        editor::focus(ui, doc);
                    }
                    inspection::Action::Fix(fix) => doc.apply_fix(&fix),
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
            let action = popup.show(ui, caret);
            self.popup_action(action);
        }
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
        match self.palette.as_mut().map(|p| p.show(ui)) {
            Some(Action::Open(file)) => {
                self.palette = None;
                self.open(&self.root.path.join(file));
            }
            Some(Action::Close) => {
                self.palette = None;
                self.focus_editor = true;
            }
            Some(Action::None) | None => {}
        }
    }
}
