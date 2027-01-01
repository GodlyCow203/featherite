//! Runs the Java engine on its own thread, so typing never waits for it.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    thread,
};

use featherite_java::{
    classpath::ClassPath,
    complete::{self, Item},
    infer::Code,
    navigate,
    source::SourceFile,
    syntax::JavaParser,
    workspace::Workspace,
};
use ropey::Rope;

use crate::{
    libraries::{self, Libraries},
    search,
};

enum Request {
    Libraries(Libraries),
    AskGradle,
    Changed { path: PathBuf, text: Rope },
    Complete { path: PathBuf, text: Rope, at: usize, revision: u64 },
    Define { path: PathBuf, text: Rope, at: usize },
}

pub enum Reply {
    Ready { classes: usize, problems: Vec<String> },
    GradleDone(Result<usize, String>),
    /// `start` is a char offset, like all positions in the app.
    Completions { path: PathBuf, revision: u64, start: usize, items: Vec<Item> },
    Definition { path: PathBuf, at: usize },
    /// The name was understood, but has no source in the project.
    NoSource(String),
    NotFound,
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
                ws: Workspace::default(),
                parser: JavaParser::default(),
                jdk: None,
                own_tx,
                reply: Arc::new(move |r| {
                    let _ = replies.send(r);
                    wake();
                }),
            };
            worker.read_sources();
            while let Ok(first) = requests.recv() {
                let mut batch = vec![first];
                batch.extend(requests.try_iter());
                for request in latest_only(batch) {
                    worker.handle(request);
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

    pub fn define(&self, path: &Path, text: &Rope, at: usize) {
        self.send(Request::Define { path: path.to_owned(), text: text.clone(), at });
    }

    pub fn ask_gradle(&self) {
        self.send(Request::AskGradle);
    }
}

/// Drops changes and completions that newer ones in the batch replace.
fn latest_only(batch: Vec<Request>) -> Vec<Request> {
    let mut last_change: HashMap<PathBuf, usize> = HashMap::new();
    let mut last_complete = None;
    for (i, r) in batch.iter().enumerate() {
        match r {
            Request::Changed { path, .. } => {
                last_change.insert(path.clone(), i);
            }
            Request::Complete { .. } => last_complete = Some(i),
            _ => {}
        }
    }
    let keep = |(i, r): &(usize, Request)| match r {
        Request::Changed { path, .. } => last_change.get(path) == Some(i),
        Request::Complete { .. } => last_complete == Some(*i),
        _ => true,
    };
    batch.into_iter().enumerate().filter(keep).map(|(_, r)| r).collect()
}

struct Worker {
    root: PathBuf,
    ws: Workspace,
    parser: JavaParser,
    jdk: Option<PathBuf>,
    own_tx: Sender<Request>,
    reply: Arc<dyn Fn(Reply) + Send + Sync>,
}

impl Worker {
    fn read_sources(&mut self) {
        for path in search::walk(&self.root).filter(|p| p.extension().is_some_and(|e| e == "java")) {
            if let Ok(text) = std::fs::read_to_string(&path) {
                self.update(&path, &Rope::from_str(&text), &text);
            }
        }
    }

    fn update(&mut self, path: &Path, rope: &Rope, text: &str) -> featherite_java::Tree {
        let tree = self.parser.parse(rope);
        self.ws.set_file(path, SourceFile::read(&tree, text));
        tree
    }

    fn handle(&mut self, request: Request) {
        match request {
            Request::Libraries(libraries) => {
                self.jdk = libraries.jdk;
                let (class_path, problems) = ClassPath::load(self.jdk.as_deref(), &libraries.jars);
                let classes = class_path.len();
                self.ws.set_class_path(class_path);
                let problems =
                    problems.iter().map(|(p, e)| format!("{}: {e}", p.display())).collect();
                (self.reply)(Reply::Ready { classes, problems });
            }
            Request::AskGradle => {
                let (root, jdk) = (self.root.clone(), self.jdk.clone());
                let (tx, reply) = (self.own_tx.clone(), self.reply.clone());
                thread::spawn(move || {
                    let result = libraries::ask_gradle(&root, jdk.as_deref());
                    let result = result.map_err(|e| e.to_string()).map(|jars| {
                        let count = jars.len();
                        let _ = tx.send(Request::Libraries(Libraries { jdk, jars, needs_gradle: false }));
                        count
                    });
                    reply(Reply::GradleDone(result));
                });
            }
            Request::Changed { path, text } => {
                let string = text.to_string();
                self.update(&path, &text, &string);
            }
            Request::Complete { path, text, at, revision } => {
                let found =
                    complete::complete(&mut self.ws, &path, &text.to_string(), text.char_to_byte(at));
                let start = text.byte_to_char(found.start);
                (self.reply)(Reply::Completions { path, revision, start, items: found.items });
            }
            Request::Define { path, text, at } => {
                let reply = self.define(&path, &text, at);
                (self.reply)(reply);
            }
        }
    }

    fn define(&mut self, path: &Path, rope: &Rope, at: usize) -> Reply {
        let text = rope.to_string();
        let tree = self.update(path, rope, &text);
        let Some(file) = self.ws.file(path) else { return Reply::NotFound };
        let code = Code::new(&self.ws, file, &text, &tree);
        let Some(target) = navigate::target_at(&code, rope.char_to_byte(at)) else {
            return Reply::NotFound;
        };
        let Some((place, byte)) = navigate::place(&self.ws, path, &target) else {
            return Reply::NoSource(target.describe(&self.ws));
        };
        // Offsets in other files match the version that was last parsed,
        // which is the one on disk unless it is open in the editor.
        let at = if place == path {
            rope.byte_to_char(byte)
        } else {
            let other = std::fs::read_to_string(&place).unwrap_or_default();
            other.get(..byte).map_or(0, |s| s.chars().count())
        };
        Reply::Definition { path: place, at }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(engine: &Engine) -> Reply {
        engine.rx.recv_timeout(std::time::Duration::from_secs(10)).expect("the engine answers")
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
        engine.define(&path, &text, at);
        let Reply::Definition { path, at } = wait(&engine) else { panic!() };
        assert!(path.ends_with("Greeter.java"));
        let source = std::fs::read_to_string(path).unwrap();
        assert!(source.chars().skip(at).collect::<String>().starts_with("greetAll()"));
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
}
