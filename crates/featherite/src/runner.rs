//! Runs builds, tests and programs, and keeps what they print.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        mpsc::{self, Receiver},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

use featherite_build::{
    ansi::{self, Span},
    highlight,
    diagnostics::{self, Diagnostic, Parser},
    process::{Event, Process, Stream},
    run::{self, Kind, RunConfig},
};

const MAX_LINES: usize = 20_000;
const MAX_PROBLEMS: usize = 1_000;

pub struct Line {
    pub spans: Vec<Span>,
    /// File and line (from 1) that a stack trace points to.
    pub link: Option<(PathBuf, usize)>,
}

pub struct Runner {
    root: PathBuf,
    wake: Arc<dyn Fn() + Send + Sync>,
    found: Option<Receiver<Vec<RunConfig>>>,
    pub configs: Vec<RunConfig>,
    pub selected: usize,
    process: Option<Process>,
    /// What was started last, for running it again.
    last: Option<(RunConfig, Vec<PathBuf>)>,
    /// One for each stream, as messages can span several lines.
    parsers: [Parser; 2],
    /// Name of what runs or ran last.
    pub name: Option<String>,
    pub lines: VecDeque<Line>,
    pub problems: Vec<Diagnostic>,
    /// Set once it ended. Holds the exit code, unless it was stopped.
    pub ended: Option<Option<i32>>,
    started: Option<Instant>,
    took: Option<Duration>,
}

impl Runner {
    pub fn new(root: PathBuf, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let (tx, found) = mpsc::channel();
        let (folder, done) = (root.clone(), wake.clone());
        thread::spawn(move || {
            let _ = tx.send(run::detect(&folder));
            done();
        });
        Self {
            root,
            wake,
            found: Some(found),
            configs: Vec::new(),
            selected: 0,
            process: None,
            last: None,
            parsers: [Parser::new(), Parser::new()],
            name: None,
            lines: VecDeque::new(),
            problems: Vec::new(),
            ended: None,
            started: None,
            took: None,
        }
    }

    pub fn is_running(&self) -> bool {
        self.process.as_ref().is_some_and(Process::is_running)
    }

    /// Starts one of `configs`, ending what runs now. With a debug port, the
    /// program waits for the debugger.
    pub fn start(
        &mut self,
        index: usize,
        class_path: &[PathBuf],
        debug_port: Option<u16>,
    ) -> Result<(), String> {
        let config = self.configs.get(index).ok_or("There is nothing to run")?.clone();
        self.start_config(&config, class_path, debug_port)?;
        self.selected = index;
        Ok(())
    }

    pub fn start_gradle(&mut self, tasks: Vec<String>) -> Result<(), String> {
        let config = RunConfig { name: tasks.join(" "), kind: Kind::Gradle { tasks } };
        self.start_config(&config, &[], None)?;
        // Offered in the toolbar from now on, like the ones that were found.
        self.selected = self.configs.iter().position(|c| *c == config).unwrap_or_else(|| {
            self.configs.push(config);
            self.configs.len() - 1
        });
        Ok(())
    }

    /// Name of what `again` would start.
    pub fn can_repeat(&self) -> Option<&str> {
        self.last.as_ref().map(|(config, _)| config.name.as_str())
    }

    /// Runs the last thing once more, ending it first if it still runs.
    pub fn again(&mut self) -> Result<(), String> {
        let (config, jars) = self.last.clone().ok_or("Nothing has run yet")?;
        self.start_config(&config, &jars, None)
    }

    fn start_config(
        &mut self,
        config: &RunConfig,
        jars: &[PathBuf],
        debug_port: Option<u16>,
    ) -> Result<(), String> {
        let command = run::command(config, &self.root, None, jars, debug_port);
        self.launch(config.name.clone(), command.map_err(|e| e.to_string())?);
        self.last = Some((config.clone(), jars.to_vec()));
        Ok(())
    }

    fn launch(&mut self, name: String, command: Command) {
        self.process = None;
        self.lines.clear();
        self.problems.clear();
        self.parsers = [Parser::new(), Parser::new()];
        self.ended = None;
        self.started = Some(Instant::now());
        self.took = None;
        self.name = Some(name);
        let wake = self.wake.clone();
        self.process = Some(Process::start(command, move || wake()));
    }

    pub fn stop(&mut self) {
        if let Some(process) = &mut self.process {
            process.stop();
        }
    }

    pub fn send_line(&mut self, text: &str) {
        if let Some(process) = self.process.as_mut().filter(|p| p.is_running()) {
            process.send_line(text);
            self.print(&format!("> {text}"));
        }
    }

    fn print(&mut self, text: &str) {
        let spans = ansi::parse(text);
        let plain: String = spans.iter().map(|s| s.text.as_str()).collect();
        let spans = if spans.iter().all(|s| s.color.is_none()) { highlight::highlight(&plain) } else { spans };
        let link = diagnostics::stack_frame(&plain)
            .and_then(|(class, file, line)| Some((source_of(&self.root, &class, &file)?, line)));
        if self.lines.len() == MAX_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(Line { spans, link });
    }

    /// Takes in new output. Returns true if a run just failed.
    pub fn poll(&mut self) -> bool {
        if let Some(configs) = self.found.as_ref().and_then(|rx| rx.try_recv().ok()) {
            // Tasks that were run in the meantime stay in the list.
            let added = std::mem::replace(&mut self.configs, configs);
            let chosen = added.get(self.selected).cloned();
            for config in added {
                if !self.configs.contains(&config) {
                    self.configs.push(config);
                }
            }
            let place = chosen.and_then(|c| self.configs.iter().position(|o| *o == c));
            self.selected = place.unwrap_or(0);
            self.found = None;
        }
        let mut failed = false;
        while let Some(event) = self.process.as_mut().and_then(Process::poll) {
            match event {
                Event::Line { stream, text } => {
                    let parser = usize::from(stream == Stream::Err);
                    let problem = self.parsers[parser].line(&text);
                    self.add_problem(problem);
                    self.print(&text);
                }
                Event::Exited { code } => {
                    for i in 0..self.parsers.len() {
                        let problem = self.parsers[i].finish();
                        self.add_problem(problem);
                    }
                    self.ended = Some(code);
                    failed = code.is_some_and(|c| c != 0);
                }
                Event::Failed(reason) => {
                    self.print(&reason);
                    self.ended = Some(None);
                    failed = true;
                }
            }
        }
        if self.ended.is_some() && self.took.is_none() {
            self.took = self.started.map(|s| s.elapsed());
        }
        failed
    }

    /// Gradle repeats the compiler's messages in its summary, so each
    /// problem is kept once.
    fn add_problem(&mut self, problem: Option<Diagnostic>) {
        if let Some(new) = problem.filter(|p| !self.problems.contains(p)) {
            if self.problems.len() < MAX_PROBLEMS {
                self.problems.push(new);
            }
        }
    }

    /// How long it has been running, or ran.
    pub fn duration(&self) -> Option<Duration> {
        // Pictures in tests must not depend on how fast the computer is.
        if cfg!(test) {
            return self.started.map(|_| Duration::from_millis(1_200));
        }
        self.took.or_else(|| self.started.map(|s| s.elapsed()))
    }

    pub fn state(&self) -> String {
        match (&self.name, self.is_running(), self.ended) {
            (None, ..) => "Nothing has run yet".into(),
            (Some(name), true, _) => format!("{name} is running"),
            (Some(name), _, Some(Some(0))) => format!("{name} finished"),
            (Some(name), _, Some(Some(code))) => format!("{name} failed with exit code {code}"),
            (Some(name), ..) => format!("{name} was stopped"),
        }
    }

    pub fn text(&self, last: usize) -> String {
        let skip = self.lines.len().saturating_sub(last);
        let line = |l: &Line| l.spans.iter().map(|s| s.text.as_str()).collect::<String>();
        self.lines.iter().skip(skip).map(line).collect::<Vec<_>>().join("\n")
    }
}

/// The project file that a class from a stack trace was compiled from.
pub fn source_of(root: &Path, class: &str, file: &str) -> Option<PathBuf> {
    let package = class.rsplit_once('.').map_or("", |(p, _)| p).replace('.', "/");
    ["src/main/java", "src/test/java", "src", ""]
        .iter()
        .map(|folder| root.join(folder).join(&package).join(file))
        .find(|path| path.is_file())
}

#[cfg(test)]
impl Runner {
    pub fn run_script(&mut self, name: &str, script: &str) {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        self.launch(name.into(), command);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn poll_until(runner: &mut Runner, done: impl Fn(&Runner) -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(10);
        let mut failed = false;
        while !done(runner) {
            failed |= runner.poll();
            assert!(Instant::now() < end, "timed out: {}", runner.text(20));
            thread::sleep(Duration::from_millis(5));
        }
        failed
    }

    fn greeter() -> Runner {
        Runner::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/greeter"), || {})
    }

    #[test]
    fn output_problems_and_failure_are_collected() {
        let mut runner = greeter();
        let script = "echo hello; printf '/p/A.java:3: error: missing return statement\\n    }\\n    ^\\n1 error\\n' >&2; exit 2";
        runner.run_script("compile", script);
        assert!(poll_until(&mut runner, |r| r.ended.is_some()), "a failed run is reported");
        assert!(runner.text(100).contains("hello"));
        assert_eq!(runner.problems.len(), 1);
        assert_eq!(runner.problems[0].line, 3);
        assert_eq!(runner.state(), "compile failed with exit code 2");
    }

    #[test]
    fn stack_traces_link_to_project_files() {
        let mut runner = greeter();
        let script = "printf '\\tat dev.sample.Greeter.greetAll(Greeter.java:23)\\n\\tat java.util.List.of(List.java:1)\\n'";
        runner.run_script("run", script);
        assert!(!poll_until(&mut runner, |r| r.ended.is_some()));
        let (path, line) = runner.lines[0].link.as_ref().unwrap();
        assert!(path.ends_with("dev/sample/Greeter.java") && *line == 23);
        assert!(runner.lines[1].link.is_none());
    }

    #[test]
    fn programs_can_be_talked_to_and_stopped() {
        let mut runner = greeter();
        runner.run_script("server", "read a; echo got $a; sleep 60");
        runner.send_line("hello there");
        poll_until(&mut runner, |r| r.text(10).contains("got hello there"));
        assert!(runner.is_running());
        runner.stop();
        poll_until(&mut runner, |r| r.ended.is_some());
        assert!(!runner.is_running());
    }

    #[test]
    fn the_sample_project_has_something_to_run() {
        let mut runner = greeter();
        poll_until(&mut runner, |r| !r.configs.is_empty());
    }
}
