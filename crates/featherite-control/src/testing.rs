use std::{
    env, fs,
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicUsize, Ordering},
};

use crate::paths::Dirs;

/// A folder that is removed with the test, even if the test fails.
pub struct Temp(PathBuf);

impl Temp {
    pub fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        // Short, because socket paths have a length limit.
        let path = env::temp_dir().join(format!("fc-{}-{n}", process::id()));
        fs::create_dir_all(path.join("project")).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn project(&self) -> PathBuf {
        self.0.join("project")
    }

    pub fn dirs(&self) -> Dirs {
        Dirs { runtime: self.0.join("run"), state: self.0.join("state") }
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
pub use ui::{spec, until, FakeIde};

#[cfg(unix)]
mod ui {
    use std::{
        path::PathBuf,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
        thread::{self, JoinHandle},
        time::{Duration, Instant},
    };

    use serde_json::{json, Value};

    use crate::{paths::Dirs, Call, CommandSpec, Risk, Server};

    pub fn until(what: &str, condition: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !condition() {
            assert!(Instant::now() < end, "waited too long until {what}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    pub fn spec(id: &str, risk: Risk) -> CommandSpec {
        CommandSpec {
            id: id.into(),
            title: format!("Title of {id}"),
            description: format!("Does {id}"),
            params: json!({ "properties": { "path": { "type": "string" } } }),
            risk,
        }
    }

    /// Answers commands on its own thread, like the frames of the real window.
    pub struct FakeIde {
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl FakeIde {
        pub fn start(dirs: &Dirs, project: PathBuf) -> Self {
            let specs = vec![
                spec("file.open", Risk::Read),
                spec("file.save_all", Risk::Edit),
                spec("view.screenshot", Risk::Read),
                spec("build.run", Risk::Run),
            ];
            let server = Server::start_for_test(dirs, &project, specs).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stopped = stop.clone();
            let thread = thread::spawn(move || {
                let mut kept = Vec::new();
                while !stopped.load(Ordering::SeqCst) {
                    while let Some(call) = server.poll() {
                        kept.extend(Self::answer(call));
                    }
                    thread::sleep(Duration::from_millis(2));
                }
            });
            Self { stop, thread: Some(thread) }
        }

        /// Gives back calls that stay open.
        fn answer(call: Call) -> Option<Call> {
            let result = match call.id.as_str() {
                "file.open" => Ok(call.args.clone()),
                "file.save_all" => Err("The disk is full".into()),
                "view.screenshot" => Ok(json!({ "image_png_base64": "iVBORw0=" })),
                "build.run" => return Some(call),
                _ => Ok(Value::Null),
            };
            call.reply(result);
            None
        }
    }

    impl Drop for FakeIde {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            let _ = self.thread.take().map(JoinHandle::join);
        }
    }
}
