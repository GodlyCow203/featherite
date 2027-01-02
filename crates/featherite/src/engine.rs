//! Runs the Java engine on its own thread, so typing never waits for it.

use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    thread,
};

use featherite_decompile::{Decompiler, Member, Origin, Place};
use featherite_java::{
    broken,
    checks::{self, Rule},
    classfile::ClassFile,
    classpath::ClassPath,
    complete::{self, Item},
    flow,
    infer::Code,
    javadoc,
    navigate::{self, Target},
    nulls,
    templates::Snippet,
    rename,
    signature::{self, SignatureHelp},
    source::SourceFile,
    spelling::Dictionary,
    syntax::JavaParser,
    types::{simple_name, Type},
    usages,
    workspace::Workspace,
};
use featherite_text::Buffer;
use ropey::Rope;

use crate::{
    document::LibraryClass,
    icons::Icon,
    inspection::{Finding, Fix, Kind},
    libraries::{self, Libraries},
    search,
    rename::{Change, Plan},
    usages::Row,
};

enum Request {
    Libraries(Libraries),
    Snippets(Vec<Snippet>),
    AskGradle,
    Changed { path: PathBuf, text: Rope },
    Complete { path: PathBuf, text: Rope, at: usize, revision: u64 },
    Define { path: PathBuf, text: Rope, at: usize, library: bool },
    /// `open` is the text of all files in the editor.
    Usages { path: PathBuf, text: Rope, at: usize, open: Vec<(PathBuf, Rope)> },
    /// `open` has to contain the file itself.
    Rename { path: PathBuf, at: usize, new: String, open: Vec<(PathBuf, Rope)> },
    Signature { path: PathBuf, text: Rope, at: usize },
    /// The file is gone.
    Forget(PathBuf),
    /// Many files may have changed.
    ReadAgain,
    Describe { path: PathBuf, text: Rope, at: usize, revision: u64 },
    Check { path: PathBuf, text: Rope, revision: u64 },
    ListLibrary(usize),
    OpenClass { class: String, member: Option<Member> },
    /// A .class file of the project.
    OpenClassFile(PathBuf),
    InstallDecompiler { then: String },
}

impl Request {
    /// The file that it is about.
    fn path(&self) -> Option<&Path> {
        match self {
            Self::Changed { path, .. }
            | Self::Complete { path, .. }
            | Self::Define { path, .. }
            | Self::Usages { path, .. }
            | Self::Rename { path, .. }
            | Self::Signature { path, .. }
            | Self::Describe { path, .. }
            | Self::Check { path, .. } => Some(path),
            _ => None,
        }
    }
}

pub enum Reply {
    Ready { classes: usize, problems: Vec<String>, libraries: Vec<String> },
    LibraryClasses { library: usize, classes: Vec<String> },
    /// A library class is being looked up. Holds its simple name.
    Opening(String),
    LibraryClass { class: LibraryClass, text: String, at: usize },
    DecompilerFailed(String),
    GradleDone(Result<usize, String>),
    /// `start` is a char offset, like all positions in the app.
    Completions { path: PathBuf, revision: u64, start: usize, items: Vec<Item> },
    Definition { path: PathBuf, at: usize },
    /// A package of a library, such as `org/bukkit`.
    Package { library: usize, name: String },
    /// A package of the project.
    Folder(PathBuf),
    /// What the source files declare. Only holds files that are new or changed.
    Kinds(HashMap<PathBuf, Icon>),
    Checked { path: PathBuf, revision: u64, findings: Vec<Finding> },
    /// None if there is no name at the cursor.
    Usages(Option<(String, Vec<Row>)>),
    Renamed(Result<Plan, String>),
    /// The parameters of the call around the cursor.
    Signature { path: PathBuf, at: usize, help: Option<SignatureHelp> },
    /// What a name stands for. None if that is not known.
    Described { path: PathBuf, revision: u64, at: usize, info: Option<Info> },
    NotFound,
}

/// What is known about a name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Info {
    pub declaration: String,
    /// Markdown, from the comment in front of it.
    pub about: Option<String>,
    /// The file or library.
    pub from: String,
}

pub struct Engine {
    tx: Sender<Request>,
    rx: Receiver<Reply>,
}

impl Engine {
    pub fn start(root: PathBuf, libraries: Libraries, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (tx, requests) = mpsc::channel();
        let (replies, rx) = mpsc::channel();
        let (own_tx, wake) = (tx.clone(), Arc::new(wake));
        let _ = tx.send(Request::Libraries(libraries));
        thread::spawn(move || {
            let mut worker = Worker {
                root,
                sources: Vec::new(),
                ws: Workspace::default(),
                parser: JavaParser::default(),
                jdk: None,
                dictionary: OnceCell::new(),
                kinds: HashMap::new(),
                new_kinds: HashMap::new(),
                decompiler: Arc::new(Decompiler::new(None, cache_folder())),
                library_sources: Vec::new(),
                last: None,
                requests,
                waiting: RefCell::default(),
                own_tx,
                reply: Arc::new(move |r| {
                    let _ = replies.send(r);
                    wake();
                }),
            };
            worker.read_sources();
            worker.send_kinds();
            while worker.wait() {
                // One at a time, as something more urgent can arrive.
                let request = worker.waiting.get_mut().remove(0);
                worker.handle(request);
                if worker.waiting.get_mut().is_empty() {
                    worker.send_kinds();
                }
            }
        });
        Self { tx, rx }
    }

    pub fn poll(&self) -> Option<Reply> {
        self.rx.try_recv().ok()
    }

    fn send(&self, request: Request) {
        // Fails only if the worker is gone; the editor still works then.
        let _ = self.tx.send(request);
    }

    pub fn changed(&self, path: &Path, text: &Rope) {
        self.send(Request::Changed { path: path.to_owned(), text: text.clone() });
    }

    pub fn complete(&self, path: &Path, text: &Rope, at: usize, revision: u64) {
        self.send(Request::Complete { path: path.to_owned(), text: text.clone(), at, revision });
    }

    /// `library` says that the text is a library class, not part of the project.
    pub fn define(&self, path: &Path, text: &Rope, at: usize, library: bool) {
        self.send(Request::Define { path: path.to_owned(), text: text.clone(), at, library });
    }

    pub fn usages(&self, path: &Path, text: &Rope, at: usize, open: Vec<(PathBuf, Rope)>) {
        self.send(Request::Usages { path: path.to_owned(), text: text.clone(), at, open });
    }

    pub fn rename(&self, path: &Path, at: usize, new: String, open: Vec<(PathBuf, Rope)>) {
        self.send(Request::Rename { path: path.to_owned(), at, new, open });
    }

    pub fn describe(&self, path: &Path, text: &Rope, at: usize, revision: u64) {
        self.send(Request::Describe { path: path.to_owned(), text: text.clone(), at, revision });
    }

    pub fn use_snippets(&self, all: Vec<Snippet>) {
        self.send(Request::Snippets(all));
    }

    pub fn read_again(&self) {
        self.send(Request::ReadAgain);
    }

    pub fn signature(&self, path: &Path, text: &Rope, at: usize) {
        self.send(Request::Signature { path: path.to_owned(), text: text.clone(), at });
    }

    pub fn forget(&self, path: &Path) {
        self.send(Request::Forget(path.to_owned()));
    }

    pub fn check(&self, path: &Path, text: &Rope, revision: u64) {
        self.send(Request::Check { path: path.to_owned(), text: text.clone(), revision });
    }

    pub fn list_library(&self, index: usize) {
        self.send(Request::ListLibrary(index));
    }

    pub fn open_class(&self, class: String) {
        self.send(Request::OpenClass { class, member: None });
    }

    pub fn open_class_file(&self, path: &Path) {
        self.send(Request::OpenClassFile(path.to_owned()));
    }

    /// Downloads the decompiler and then shows a class with it.
    pub fn install_decompiler(&self, then: String) {
        self.send(Request::InstallDecompiler { then });
    }

    pub fn ask_gradle(&self) {
        self.send(Request::AskGradle);
    }
}

/// Drops changes and completions that newer ones in the batch replace.
fn latest_only(batch: Vec<Request>) -> Vec<Request> {
    let mut last_change: HashMap<PathBuf, usize> = HashMap::new();
    let (mut last_complete, mut last_check, mut last_signature) = (None, None, None);
    for (i, r) in batch.iter().enumerate() {
        match r {
            Request::Changed { path, .. } => {
                last_change.insert(path.clone(), i);
            }
            Request::Complete { .. } => last_complete = Some(i),
            Request::Check { .. } => last_check = Some(i),
            Request::Signature { .. } => last_signature = Some(i),
            _ => {}
        }
    }
    let keep = |(i, r): &(usize, Request)| match r {
        Request::Changed { path, .. } => last_change.get(path) == Some(i),
        Request::Complete { .. } => last_complete == Some(*i),
        Request::Check { .. } => last_check == Some(*i),
        Request::Signature { .. } => last_signature == Some(*i),
        _ => true,
    };
    let mut left: Vec<Request> = batch.into_iter().enumerate().filter(keep).map(|(_, r)| r).collect();
    // Somebody waits for these, so they go before checks and suggestions.
    left.sort_by_key(|r| match r {
        Request::Libraries(_) => 0,
        Request::Define { .. } | Request::OpenClass { .. } => 1,
        Request::Check { .. } => 3,
        _ => 2,
    });
    left
}

struct Worker {
    root: PathBuf,
    /// Folders with the code that is built. Empty if nobody knows.
    sources: Vec<PathBuf>,
    ws: Workspace,
    parser: JavaParser,
    jdk: Option<PathBuf>,
    /// Read when a file is checked for the first time.
    dictionary: OnceCell<Option<Dictionary>>,
    kinds: HashMap<PathBuf, Icon>,
    /// Not sent to the window yet.
    new_kinds: HashMap<PathBuf, Icon>,
    decompiler: Arc<Decompiler>,
    /// Source files of libraries that were read last, as unpacking takes time.
    library_sources: Vec<(String, Option<Arc<str>>)>,
    /// The file that is being edited, as it was parsed last.
    last: Option<(PathBuf, Rope, featherite_java::Tree)>,
    requests: Receiver<Request>,
    /// In the order in which they are worked on.
    waiting: RefCell<Vec<Request>>,
    own_tx: Sender<Request>,
    reply: Arc<dyn Fn(Reply) + Send + Sync>,
}

impl Worker {
    /// Waits until there is something to do. False when the window is gone.
    fn wait(&mut self) -> bool {
        if self.waiting.get_mut().is_empty() {
            match self.requests.recv() {
                Ok(first) => self.waiting.get_mut().push(first),
                Err(_) => return false,
            }
        }
        self.look_for_requests();
        true
    }

    /// Whether anything new arrived.
    fn look_for_requests(&self) -> bool {
        let new: Vec<Request> = self.requests.try_iter().collect();
        if new.is_empty() {
            return false;
        }
        let mut waiting = self.waiting.borrow_mut();
        let all = waiting.drain(..).chain(new).collect();
        *waiting = latest_only(all);
        true
    }

    fn read_sources(&mut self) {
        for path in search::walk(&self.root).filter(|p| p.extension().is_some_and(|e| e == "java")) {
            if let Ok(text) = std::fs::read_to_string(&path) {
                self.update(&path, &Rope::from_str(&text), &text);
            }
        }
    }

    fn update(&mut self, path: &Path, rope: &Rope, text: &str) -> featherite_java::Tree {
        let tree = match &self.last {
            Some((file, before, old)) if file == path => self.parser.parse_again(old, before, rope),
            _ => self.parser.parse(rope),
        };
        let file = SourceFile::read(&tree, text);
        if let Some(kind) = Icon::for_source(&file) {
            if self.kinds.insert(path.to_owned(), kind) != Some(kind) {
                self.new_kinds.insert(path.to_owned(), kind);
            }
        }
        if Libraries::builds(&self.sources, path) {
            self.ws.set_file(path, file);
        } else {
            // Its classes would get in the way of those that are built.
            self.ws.remove_file(path);
        }
        tree
    }

    fn send_kinds(&mut self) {
        if !self.new_kinds.is_empty() {
            (self.reply)(Reply::Kinds(std::mem::take(&mut self.new_kinds)));
        }
    }

    fn handle(&mut self, request: Request) {
        if let Some(path) = request.path() {
            self.ws.look_from(path);
        }
        match request {
            Request::Libraries(libraries) => {
                self.jdk = libraries.jdk;
                self.sources = libraries.sources;
                self.decompiler = Arc::new(Decompiler::new(self.jdk.clone(), cache_folder()));
                let (mut class_path, problems) = ClassPath::load(self.jdk.as_deref(), &libraries.jars);
                class_path.set_modules(&libraries.modules);
                let classes = class_path.len();
                let name = |path: Option<&Path>| match path.or(self.jdk.as_deref()) {
                    Some(p) if path.is_none() => format!("JDK ({})", file_name(p)),
                    Some(p) => file_name(p).trim_end_matches(".jar").to_owned(),
                    None => "JDK".to_owned(),
                };
                let names = class_path.libraries().into_iter().map(name).collect();
                self.ws.set_class_path(class_path);
                self.library_sources.clear();
                let problems =
                    problems.iter().map(|(p, e)| format!("{}: {e}", p.display())).collect();
                (self.reply)(Reply::Ready { classes, problems, libraries: names });
            }
            Request::Snippets(all) => self.ws.snippets = all,
            Request::AskGradle => {
                let (root, jdk) = (self.root.clone(), self.jdk.clone());
                let (tx, reply) = (self.own_tx.clone(), self.reply.clone());
                thread::spawn(move || {
                    let result = libraries::ask_gradle(&root, jdk.as_deref());
                    let result = result.map_err(|e| e.to_string()).map(|libraries| {
                        let count = libraries.jars.len();
                        let _ = tx.send(Request::Libraries(Libraries { jdk, ..libraries }));
                        let _ = tx.send(Request::ReadAgain);
                        count
                    });
                    reply(Reply::GradleDone(result));
                });
            }
            Request::Changed { path, text } => {
                let string = text.to_string();
                let tree = self.update(&path, &text, &string);
                self.last = Some((path, text, tree));
            }
            Request::Complete { path, text, at, revision } => {
                let known = self.last.as_ref().filter(|l| l.0 == path).map(|(_, rope, tree)| (rope, tree));
                let (string, byte) = (text.to_string(), text.char_to_byte(at));
                let found = complete::complete_from(&mut self.ws, &path, &string, byte, known);
                let start = text.byte_to_char(found.start);
                (self.reply)(Reply::Completions { path, revision, start, items: found.items });
            }
            Request::Define { path, text, at, library } => {
                if let Some(reply) = self.define(&path, &text, at, library) {
                    (self.reply)(reply);
                }
            }
            Request::Usages { path, text, at, open } => {
                let found = self.usages(&path, &text, at, open);
                (self.reply)(Reply::Usages(found));
            }
            Request::Rename { path, at, new, open } => {
                let plan = self.rename(&path, at, &new, open);
                (self.reply)(Reply::Renamed(plan));
            }
            Request::Describe { path, text, at, revision } => {
                let source = text.to_string();
                let tree = self.parser.parse(&text);
                let file = SourceFile::read(&tree, &source);
                let code = Code::new(&self.ws, &file, &source, &tree);
                let target = navigate::target_at(&code, text.char_to_byte(at.min(text.len_chars())));
                let info = target.map(|t| self.info(&t));
                (self.reply)(Reply::Described { path, revision, at, info });
            }
            Request::OpenClassFile(path) => {
                // The folders above have to fit the package, as the JVM wants it.
                let class = std::fs::read(&path).ok().and_then(|b| ClassFile::parse(&b));
                let found = class.and_then(|c| {
                    let inside = format!("/{}.class", c.name);
                    let root = path.to_str()?.strip_suffix(&inside)?.to_owned();
                    Some((c.name, root))
                });
                match found {
                    Some((name, root)) => self.decompile(name, None, Place::Folder(root.into())),
                    None => (self.reply)(Reply::NotFound),
                }
            }
            Request::ReadAgain => {
                let gone: Vec<PathBuf> = self.ws.files().map(|f| f.0.to_owned()).filter(|p| !p.exists()).collect();
                for path in gone {
                    self.ws.remove_file(&path);
                    self.kinds.remove(&path);
                }
                self.read_sources();
            }
            Request::Signature { path, text, at } => {
                let known = self.last.as_ref().filter(|l| l.0 == path).map(|(_, rope, tree)| (rope, tree));
                let (string, byte) = (text.to_string(), text.char_to_byte(at));
                let help = signature::signature_from(&mut self.ws, &path, &string, byte, known);
                (self.reply)(Reply::Signature { path, at, help });
            }
            Request::Forget(path) => {
                self.ws.remove_file(&path);
                self.kinds.remove(&path);
            }
            Request::Check { path, text, revision } => {
                match self.check(&path, &text) {
                    Some(findings) => (self.reply)(Reply::Checked { path, revision, findings }),
                    None => {
                        // Done later, unless the text is not the same anymore.
                        let waiting = self.waiting.get_mut();
                        let changed = |r: &Request| matches!(r, Request::Changed { path: p, .. } | Request::Check { path: p, .. } if *p == path);
                        if !waiting.iter().any(changed) {
                            waiting.push(Request::Check { path, text, revision });
                        }
                    }
                }
            }
            Request::ListLibrary(library) => {
                let classes = self.ws.class_path().classes_of(library);
                (self.reply)(Reply::LibraryClasses { library, classes });
            }
            Request::OpenClass { class, member } => self.open_class(class, member),
            Request::InstallDecompiler { then } => {
                let (tool, reply, tx) =
                    (self.decompiler.clone(), self.reply.clone(), self.own_tx.clone());
                thread::spawn(move || match tool.install_tool() {
                    Ok(()) => {
                        let _ = tx.send(Request::OpenClass { class: then, member: None });
                    }
                    Err(e) => reply(Reply::DecompilerFailed(e)),
                });
            }
        }
    }

    /// None if it was given up for something more urgent.
    fn check(&mut self, path: &Path, rope: &Rope) -> Option<Vec<Finding>> {
        let text = rope.to_string();
        let tree = self.update(path, rope, &text);
        let at = |byte: usize| rope.byte_to_char(byte.min(rope.len_bytes()));
        let chars = |range: &Range<usize>| at(range.start)..at(range.end);
        let fixes = |fixes: Vec<checks::Fix>| -> Vec<Fix> {
            let fix = |f: checks::Fix| Fix { range: chars(&f.range), title: f.title, text: f.text };
            fixes.into_iter().map(fix).collect()
        };
        let finding = |p: checks::Problem| Finding {
            kind: match p.severity {
                checks::Severity::Error => Kind::Error,
                checks::Severity::Warning => Kind::Warning,
                checks::Severity::Hint => Kind::Hint,
            },
            rule: p.rule,
            range: chars(&p.range),
            message: p.message,
            details: p.details,
            related: p.related.map(|r| (chars(&r.range), r.note)),
            fixes: fixes(p.fixes),
        };
        let mut out: Vec<Finding> = broken::check(&tree, &text).into_iter().map(finding).collect();
        let broken = !out.is_empty();
        if let Some(file) = self.ws.file(path) {
            let stop = || self.look_for_requests();
            let code = Code::new(&self.ws, file, &text, &tree).stop_when(&stop);
            let mut found = checks::check(&code);
            found.extend(featherite_java::analyze(&code));
            if broken {
                // What can't be read may use what looks unused, and its own
                // message is enough for the line.
                let lines: Vec<usize> = out.iter().map(|f| rope.char_to_line(f.range.start.min(rope.len_chars()))).collect();
                found.retain(|p| p.severity == checks::Severity::Error && !lines.contains(&rope.byte_to_line(p.range.start.min(rope.len_bytes()))));
            } else {
                found.extend(nulls::check(&code));
                found.extend(flow::check(&code));
            }
            if code.is_stopped() {
                return None;
            }
            out.extend(found.into_iter().map(finding));
        }
        let typos = self.dictionary.get_or_init(dictionary).iter().flat_map(|d| d.check(&tree, &text));
        out.extend(typos.map(|t| Finding {
            rule: Rule::Spelling,
            details: format!("The English dictionary doesn't have `{}`. If it is a name or a word of another language, you can ignore this.", t.word),
            fixes: fixes(t.fixes),
            ..Finding::plain(Kind::Typo, chars(&t.range), format!("Typo: '{}'", t.word))
        }));
        Some(out)
    }

    fn usages(&mut self, path: &Path, rope: &Rope, at: usize, open: Vec<(PathBuf, Rope)>) -> Option<(String, Vec<Row>)> {
        let text = rope.to_string();
        let tree = self.parser.parse(rope);
        let file = SourceFile::read(&tree, &text);
        let target = {
            let code = Code::new(&self.ws, &file, &text, &tree);
            usages::target_at(&code, rope.char_to_byte(at))?
        };
        let name = target.name().to_owned();
        // Files may have changed outside of Featherite. What is in the editor
        // counts more than what is on the disk.
        let open: HashMap<PathBuf, Rope> = open.into_iter().collect();
        let mut sources: HashMap<PathBuf, String> = HashMap::new();
        for path in search::walk(&self.root).filter(|p| p.extension().is_some_and(|e| e == "java")) {
            let text = match open.get(&path) {
                Some(rope) => rope.to_string(),
                None => std::fs::read_to_string(&path).unwrap_or_default(),
            };
            if text.contains(&name) {
                self.update(&path, &Rope::from_str(&text), &text);
                sources.insert(path, text);
            }
        }
        let source = |p: &Path| sources.get(p).cloned();
        let (found, doubts) = usages::find_with_doubts(&self.ws, &source, path, &target);
        let sure = found.into_iter().filter(|u| !u.declaration).map(|u| (u.path, u.range, false));
        let maybe = doubts.into_iter().map(|(path, at)| (path, at..at + name.len(), true));
        let mut rows: Vec<Row> = sure
            .chain(maybe)
            .filter_map(|(path, range, maybe)| Row::new(&path, sources.get(&path)?, range, maybe))
            .collect();
        rows.sort_by(|a, b| (&a.path, a.line, a.col).cmp(&(&b.path, b.line, b.col)));
        let title = if matches!(target, Target::Method { .. }) { format!("{name}()") } else { name };
        Some((title, rows))
    }

    fn rename(&mut self, path: &Path, at: usize, new: &str, open: Vec<(PathBuf, Rope)>) -> Result<Plan, String> {
        let open: HashMap<PathBuf, Rope> = open.into_iter().collect();
        // As the editor sees a file, with the same kind of line ends.
        let read = |path: &Path| match open.get(path) {
            Some(rope) => Some(rope.to_string()),
            None => Buffer::open(path).ok().map(|b| b.rope().to_string()),
        };
        let (java, others): (Vec<PathBuf>, Vec<PathBuf>) =
            search::walk(&self.root).partition(|p| p.extension().is_some_and(|e| e == "java"));
        let sources: HashMap<PathBuf, String> =
            java.into_iter().filter_map(|p| read(&p).map(|text| (p, text))).collect();
        for (path, text) in &sources {
            self.update(path, &Rope::from_str(text), text);
        }
        let gone: Vec<PathBuf> =
            self.ws.files().map(|f| f.0.to_owned()).filter(|p| !sources.contains_key(p)).collect();
        gone.iter().for_each(|p| self.ws.remove_file(p));

        let text = sources.get(path).ok_or("This file is not part of the project.")?;
        let rope = Rope::from_str(text);
        let byte = rope.char_to_byte(at.min(rope.len_chars()));
        let source = |p: &Path| sources.get(p).cloned();
        let found = rename::rename(&self.ws, &source, path, byte, new)?;
        let first = found.edits.first().ok_or("There is nothing to rename.")?;
        let old = sources.get(&first.path).and_then(|t| t.get(first.range.clone())).unwrap_or_default().to_owned();
        let mut changes: Vec<Change> = Vec::new();
        for file in found.edits.chunk_by(|a, b| a.path == b.path) {
            let before = sources.get(&file[0].path).cloned().ok_or("A file is missing.")?;
            let rope = Rope::from_str(&before);
            let edits = file.iter().map(|e| {
                (rope.byte_to_char(e.range.start)..rope.byte_to_char(e.range.end), e.text.clone())
            });
            changes.push(Change { path: file[0].path.clone(), edits: edits.collect(), before });
        }
        // Minecraft finds a plugin by the full name in plugin.yml.
        if let Some(full) = found.move_file.as_ref().and_then(|(from, _)| self.full_name(from, &old)) {
            const KINDS: [&str; 8] = ["yml", "yaml", "json", "xml", "toml", "properties", "kts", "gradle"];
            let is_text = |p: &PathBuf| {
                p.extension().is_some_and(|e| KINDS.iter().any(|k| e == *k)) || p.parent().is_some_and(|f| f.ends_with("META-INF/services"))
            };
            for path in others.into_iter().filter(is_text) {
                let Some(before) = read(&path).filter(|t| t.contains(&full)) else { continue };
                let edits = crate::rename::full_names(&before, &full, new);
                if !edits.is_empty() {
                    changes.push(Change { path, before, edits });
                }
            }
        }
        Ok(Plan { old, new: new.to_owned(), changes, moved: found.move_file })
    }

    /// With the package, as plugin.yml has it.
    fn full_name(&self, path: &Path, class: &str) -> Option<String> {
        let end = format!("/{class}");
        let names = self.ws.classes_with_prefix(class);
        let full = names.filter(|n| n.ends_with(&end)).find(|n| self.ws.source_of(n) == Some(path))?;
        Some(full.replace('/', "."))
    }

    /// Decompiling can take seconds, so it gets a thread of its own.
    fn open_class(&self, class: String, member: Option<Member>) {
        match self.place_of(&class) {
            Some(place) => self.decompile(class, member, place),
            None => (self.reply)(Reply::NotFound),
        }
    }

    /// Where the compiled class is.
    fn place_of(&self, class: &str) -> Option<Place> {
        let top = class.split('$').next().unwrap_or(class).to_owned();
        let class_path = self.ws.class_path();
        let library = class_path.library_of(&top).and_then(|i| class_path.libraries().get(i).copied());
        match (library, &self.jdk) {
            (Some(Some(path)), _) if path.is_dir() => Some(Place::Folder(path.to_owned())),
            (Some(Some(path)), _) => Some(Place::Jar(path.to_owned())),
            (Some(None), Some(home)) => Some(Place::Jdk(home.clone())),
            _ => None,
        }
    }

    /// The real source of a library class, if its sources are on the disk.
    fn library_source(&mut self, class: &str) -> Option<Arc<str>> {
        const KEPT: usize = 12;
        let top = class.split('$').next().unwrap_or(class);
        if let Some((_, known)) = self.library_sources.iter().find(|(name, _)| name == top) {
            return known.clone();
        }
        let found = self.place_of(top).and_then(|place| Decompiler::real_source(top, &place)).map(Arc::from);
        if self.library_sources.len() == KEPT {
            self.library_sources.remove(0);
        }
        self.library_sources.push((top.to_owned(), found.clone()));
        found
    }

    /// The comment in front of a declaration, as Markdown.
    fn comment_of(&mut self, target: &Target) -> Option<String> {
        if let Target::Local { .. } = target {
            return None;
        }
        let comment = match navigate::place(&self.ws, Path::new(""), target) {
            Some((path, at)) => javadoc::comment(&std::fs::read_to_string(path).ok()?, at),
            None => {
                let (class, member) = library_member(target.clone());
                let source = self.library_source(&class)?;
                javadoc::comment(&source, featherite_decompile::declaration(&source, &member)?)
            }
        };
        Some(javadoc::markdown(&comment?)).filter(|text| !text.is_empty())
    }

    fn info(&mut self, target: &Target) -> Info {
        let mut about = self.comment_of(target);
        if about.is_none() {
            about = target.inherited(&self.ws).iter().find_map(|t| self.comment_of(t));
        }
        if let (None, Target::Method { class, method }) = (&about, target) {
            if method.name == "<init>" {
                about = self.comment_of(&Target::Class(class.clone()));
            }
        }
        let class = match target {
            Target::Local { .. } => None,
            Target::Class(class) | Target::Field { class, .. } | Target::Method { class, .. } => Some(class.as_str()),
        };
        let from = class.and_then(|class| match self.ws.source_of(class) {
            Some(path) => Some(file_name(path)),
            None => match self.place_of(class)? {
                Place::Jar(path) | Place::Folder(path) => Some(file_name(&path).trim_end_matches(".jar").to_owned()),
                Place::Jdk(home) => Some(format!("JDK ({})", file_name(&home))),
            },
        });
        Info { declaration: target.describe_fully(&self.ws), about, from: from.unwrap_or_default() }
    }

    fn decompile(&self, class: String, member: Option<Member>, place: Place) {
        let top = class.split('$').next().unwrap_or(&class).to_owned();
        let simple = simple_name(&top).to_owned();
        (self.reply)(Reply::Opening(simple));
        let (decompiler, reply) = (self.decompiler.clone(), self.reply.clone());
        thread::spawn(move || {
            let mut source = decompiler.source(&top, &place);
            let mut comments = javadoc::tidy(&source.text);
            source.text = std::mem::take(&mut comments.text);
            let member = member.unwrap_or_else(|| Member::Class(class));
            let byte = featherite_decompile::declaration(&source.text, &member).unwrap_or(0);
            let at = source.text.get(..byte).map_or(0, |t| t.chars().count());
            let outline = matches!(source.origin, Origin::Outline);
            let what = match source.origin {
                Origin::Sources => "Source code of a library.",
                Origin::Decompiled => "Decompiled from a library. Comments and some names are lost.",
                Origin::Outline => "Only the declarations of a library class.",
            };
            let note = source.note.map_or_else(|| what.to_owned(), |n| format!("{what} {n}"));
            let can_install = outline && !decompiler.tool_ready();
            let class = LibraryClass { name: top, note, can_install, rewritten: !matches!(source.origin, Origin::Sources), comments };
            reply(Reply::LibraryClass { class, text: source.text, at });
        });
    }

    /// Where the package at `at` is.
    fn package(&self, code: &Code, at: usize) -> Option<Reply> {
        let name = navigate::package_at(code, at)?;
        let own = self.ws.files().find_map(|(path, file)| {
            // `a/b/c` starts two folders further up when `a` was clicked.
            let deeper = file.package.strip_prefix(&name)?;
            if !deeper.is_empty() && !deeper.starts_with('/') {
                return None;
            }
            path.parent()?.ancestors().nth(deeper.matches('/').count()).map(Path::to_owned)
        });
        if let Some(folder) = own {
            return Some(Reply::Folder(folder));
        }
        let libraries = self.ws.class_path();
        let direct = libraries.in_package(&name).next().map(str::to_owned);
        let class = direct.or_else(|| libraries.below(&format!("{name}/")).next().map(str::to_owned))?;
        Some(Reply::Package { library: libraries.library_of(&class)?, name })
    }

    /// None if the answer comes later, from a library.
    fn define(&mut self, path: &Path, rope: &Rope, at: usize, library: bool) -> Option<Reply> {
        let text = rope.to_string();
        let tree = self.parser.parse(rope);
        let file = SourceFile::read(&tree, &text);
        if !library {
            self.ws.set_file(path, file.clone());
        }
        let code = Code::new(&self.ws, &file, &text, &tree);
        let Some(target) = navigate::target_at(&code, rope.char_to_byte(at)) else {
            return Some(self.package(&code, rope.char_to_byte(at)).unwrap_or(Reply::NotFound));
        };
        let place = match &target {
            Target::Local { at, .. } => Some((path.to_owned(), *at)),
            _ => navigate::place(&self.ws, path, &target),
        };
        let Some((place, byte)) = place else {
            let (class, member) = library_member(target);
            self.open_class(class, Some(member));
            return None;
        };
        // Offsets in other files match the version that was last parsed,
        // which is the one on disk unless it is open in the editor.
        let at = if place == path {
            rope.byte_to_char(byte)
        } else {
            let other = std::fs::read_to_string(&place).unwrap_or_default();
            other.get(..byte).map_or(0, |s| s.chars().count())
        };
        Some(Reply::Definition { path: place, at })
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// The word lists that most Linux systems come with.
fn dictionary() -> Option<Dictionary> {
    // Pictures in tests must not depend on the computer.
    if cfg!(test) {
        return None;
    }
    // `words` is nearly always a link to one of the others.
    let folder = Path::new("/usr/share/dict");
    let mut lists = vec![folder.join("american-english"), folder.join("british-english")];
    if !lists.iter().any(|l| l.is_file()) {
        lists = vec![folder.join("words")];
    }
    Dictionary::load(&lists.iter().map(PathBuf::as_path).collect::<Vec<_>>())
}

fn cache_folder() -> PathBuf {
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from);
    let cache = cache.or_else(|| Some(std::env::home_dir()?.join(".cache")));
    cache.unwrap_or_else(std::env::temp_dir).join("featherite/libraries")
}

/// The class to open for a target, and what to look for in it.
fn library_member(target: Target) -> (String, Member) {
    fn erased(ty: &Type) -> String {
        match ty {
            Type::Class { name, .. } => simple_name(name).to_owned(),
            Type::Array(inner) => format!("{}[]", erased(inner)),
            other => other.to_string(),
        }
    }
    match target {
        Target::Field { class, field } => {
            (class.clone(), Member::Field { class, name: field.name })
        }
        Target::Method { class, method } => {
            let params = method.params.iter().map(|p| erased(&p.ty)).collect();
            (class.clone(), Member::Method { class, name: method.name, params })
        }
        Target::Class(class) => (class.clone(), Member::Class(class)),
        Target::Local { name, .. } => (name.clone(), Member::Class(name)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(engine: &Engine) -> Reply {
        loop {
            let limit = std::time::Duration::from_secs(10);
            match engine.rx.recv_timeout(limit).expect("the engine answers") {
                Reply::Kinds(_) | Reply::Opening(_) => {}
                reply => return reply,
            }
        }
    }

    #[test]
    fn answers_completions_and_definitions_for_a_project() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/greeter");
        let engine = Engine::start(root.clone(), Libraries::default(), || {});
        assert!(matches!(wait(&engine), Reply::Ready { classes: 0, .. }));

        let path = root.join("src/main/java/dev/sample/Main.java");
        let text = Rope::from_str("package dev.sample; // é\nclass Main { void f(Greeter g) { g.gre } }");
        let at = text.to_string().chars().collect::<Vec<_>>().windows(5).position(|w| w == ['g', '.', 'g', 'r', 'e']).unwrap() + 5;
        engine.complete(&path, &text, at, 7);
        let Reply::Completions { start, items, revision, .. } = wait(&engine) else { panic!() };
        assert_eq!((start, revision), (at - 3, 7));
        assert_eq!(items[0].label, "greetAll");

        let text = Rope::from_str(&text.to_string().replace("g.gre", "g.greetAll();"));
        engine.define(&path, &text, at, false);
        let Reply::Definition { path, at } = wait(&engine) else { panic!() };
        assert!(path.ends_with("Greeter.java"));
        let source = std::fs::read_to_string(path).unwrap();
        assert!(source.chars().skip(at).collect::<String>().starts_with("greetAll()"));
    }

    /// The settings tell warnings apart by their text.
    #[test]
    fn warnings_can_be_turned_off_one_by_one() {
        use crate::settings::Settings;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/greeter");
        let engine = Engine::start(root.clone(), Libraries::default(), || {});
        assert!(matches!(wait(&engine), Reply::Ready { .. }));
        let code = "import java.util.List;\nclass T { void f() { String x = null; x.trim(); try { f(); } catch (Exception e) { } } }";
        engine.check(&root.join("T.java"), &Rope::from_str(code), 1);
        let Reply::Checked { findings, .. } = wait(&engine) else { panic!() };
        let shown = |settings: Settings| findings.iter().filter(|f| f.is_wanted(&settings)).count();
        let all = Settings::default();
        assert_eq!(shown(all.clone()), 3, "{findings:?}");
        assert_eq!(shown(Settings { null_warnings: false, ..all.clone() }), 2);
        assert_eq!(shown(Settings { import_warnings: false, ..all.clone() }), 2);
        assert_eq!(shown(Settings { null_warnings: false, import_warnings: false, ..all.clone() }), 1);
        assert_eq!(shown(Settings { warnings: false, ..all }), 0);
    }

    #[test]
    fn going_to_a_declaration_does_not_wait_for_checks() {
        let check = Request::Check { path: "A".into(), text: Rope::new(), revision: 1 };
        let define = Request::Define { path: "A".into(), text: Rope::new(), at: 0, library: false };
        let left = latest_only(vec![check, define]);
        assert!(matches!(left[..], [Request::Define { .. }, Request::Check { .. }]));
    }

    #[test]
    fn a_check_gives_way_and_is_done_later() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/greeter");
        let engine = Engine::start(root.clone(), Libraries::default(), || {});
        assert!(matches!(wait(&engine), Reply::Ready { .. }));
        let path = root.join("src/main/java/dev/sample/Main.java");
        let body = "void f(Greeter g) { String x = null; x.trim(); g.greetAll(); }\n".repeat(3000);
        let text = Rope::from_str(&format!("package dev.sample;\nclass Main {{\n{body} void h(Greeter g) {{ g.gre(); }} }}"));
        let at = text.len_chars() - 7;
        engine.check(&path, &text, 5);
        std::thread::sleep(std::time::Duration::from_millis(30));
        engine.complete(&path, &text, at, 5);
        assert!(matches!(wait(&engine), Reply::Completions { .. }), "suggestions don't wait");
        let Reply::Checked { revision, findings, .. } = wait(&engine) else { panic!() };
        assert_eq!(revision, 5);
        assert!(!findings.is_empty());
    }

    #[test]
    fn outdated_requests_are_skipped() {
        let change = |p: &str| Request::Changed { path: p.into(), text: Rope::new() };
        let complete = |revision| Request::Complete {
            path: "A".into(),
            text: Rope::new(),
            at: 0,
            revision,
        };
        let batch = vec![change("A"), complete(1), change("B"), change("A"), complete(2)];
        let left = latest_only(batch);
        assert_eq!(left.len(), 3);
        assert!(matches!(left.last(), Some(Request::Complete { revision: 2, .. })));
    }

    #[test]
    fn library_classes_are_listed_and_opened() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let jar = crates.join("featherite-java/tests/fixtures/sample.jar");
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/greeter");
        let libraries = Libraries { jars: vec![jar], ..Libraries::default() };
        let engine = Engine::start(root.clone(), libraries, || {});
        let Reply::Ready { libraries, .. } = wait(&engine) else { panic!() };
        assert_eq!(libraries, ["sample"]);
        engine.list_library(0);
        let Reply::LibraryClasses { classes, .. } = wait(&engine) else { panic!() };
        assert_eq!(classes, ["fixture/Sample"]);

        // Without a JDK there is nothing to decompile with.
        let text = Rope::from_str("class T { void f(fixture.Sample s) { s.group(null, 1); } }");
        let at = text.to_string().find("group").unwrap();
        engine.define(&root.join("T.java"), &text, at, false);
        let Reply::LibraryClass { class, text, at } = wait(&engine) else { panic!() };
        assert_eq!(class.name, "fixture/Sample");
        assert!(class.note.starts_with("Only the declarations"), "{}", class.note);
        assert!(text.chars().skip(at).collect::<String>().starts_with("group("), "{text}");
    }
}
