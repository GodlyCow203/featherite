//! Answers questions inside the IDE by running the `claude` program (Claude Code), which the user
//! has installed and signed in to. Works with version 2.1.259 or newer.

mod command;
mod failure;
mod process;
mod prompt;
mod stream;
#[cfg(all(test, unix))]
mod tests;

use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
        Arc,
    },
    thread::{self, JoinHandle},
};

pub use command::setup_command;
pub use process::OWNER_VARIABLE;
pub use prompt::rescue_prompt;
pub use stream::model_label;

use process::{Job, Signal};
use stream::Update;

/// The name of the IDE's MCP server. Claude Code calls its tools `mcp__featherite__<tool>`.
const SERVER: &str = "featherite";

/// What the user is looking at. It is passed on as data, shortened where it is long.
#[derive(Debug, Clone, Default)]
pub struct Context {
    pub project: PathBuf,
    pub file: Option<PathBuf>,
    /// Counts from 1.
    pub line: Option<usize>,
    pub selection: Option<String>,
    pub problems: Vec<String>,
    /// What the user put next to the question.
    pub attached: Vec<Attached>,
}

/// Code or output that belongs to a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attached {
    /// Such as `src/Main.java, lines 3 to 9`.
    pub title: String,
    /// None if the title names a file that the assistant can read itself.
    pub text: Option<String>,
}

/// What the assistant may do. Claude Code enforces this, the prompt only mentions it.
///
/// Every combination runs with `--permission-mode=dontAsk`, which denies any call that is not
/// allowed below, and with `--restricted`, which keeps the file tools inside the project and
/// ignores settings, hooks and plugins, so that neither the user's nor the project's own rules
/// can allow more. `--strict-mcp-config` leaves out all other MCP servers.
///
/// | `may_edit` | `may_run` | built-in tools (`--tools`)     | IDE tools, with `control`  |
/// |------------|-----------|--------------------------------|----------------------------|
/// | no         | no        | Read, Glob, Grep               | `read`                     |
/// | yes        | no        | and Edit, Write                | `read`, `edit`             |
/// | no         | yes       | Read, Glob, Grep               | `read`, `run`              |
/// | yes        | yes       | and Edit, Write, Bash          | `read`, `edit`, `run`      |
///
/// Edit, Write, Bash and the IDE tools of the row are listed in `--allowedTools`, the remaining
/// IDE tools in `--disallowedTools`. Reading needs no entry.
///
/// A shell can change any file, also outside the project, so Bash needs both permissions. With
/// `may_run` alone only the IDE's own tools can run something, and without `control` nothing can.
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub ide_executable: PathBuf,
    /// Connect the IDE's MCP server.
    pub control: bool,
    pub may_edit: bool,
    pub may_run: bool,
    pub ide_tools: IdeTools,
    /// A name that Claude Code knows, such as `opus`. None for the user's usual one.
    pub model: Option<String>,
    /// How long it thinks, such as `high`. None for the usual.
    pub effort: Option<String>,
}

/// The names of the IDE's MCP tools, such as `file_open`, sorted by what they need.
///
/// Claude Code does not allow a tool because of its `readOnlyHint`, and a tool missing here is
/// always denied.
#[derive(Debug, Clone, Default)]
pub struct IdeTools {
    /// Tools that change no files and start no programs.
    pub read: Vec<String>,
    /// Allowed with `may_edit`.
    pub edit: Vec<String>,
    /// Allowed with `may_run`. A tool that runs any command it is given can also change files.
    pub run: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The next piece of the answer, in Markdown.
    Text(String),
    /// The model that answers, such as `claude-opus-5-6`.
    Model(String),
    /// The next piece of its thoughts. Empty if it thinks without showing them.
    Thinking(String),
    Tool { id: String, name: String, summary: String },
    /// `ok` is false if the tool failed or was not allowed. `output` is shortened.
    ToolDone { id: String, name: String, ok: bool, output: String },
    /// The estimated cost of this answer. A subscription is not charged for it.
    Done { cost_usd: Option<f64> },
    Failed(String),
}

pub struct Assistant {
    options: Options,
    wake: Arc<dyn Fn() + Send + Sync>,
    /// Looked up for each question if not set, so Claude Code can be installed meanwhile.
    program: Option<PathBuf>,
    owner: String,
    conversation: Conversation,
    current: Option<Answer>,
    /// Threads that still clean up after an answer.
    finishing: Vec<JoinHandle<()>>,
}

#[derive(Default)]
struct Conversation {
    project: PathBuf,
    session: Option<String>,
    cost: f64,
}

struct Answer {
    signals: Sender<Signal>,
    updates: Receiver<Update>,
    thread: JoinHandle<()>,
}

impl Assistant {
    /// Whether Claude Code is installed. Being signed in only shows with the first question.
    pub fn is_available() -> bool {
        command::find_program().is_some()
    }

    /// `wake` is called from another thread whenever `poll` has something new.
    pub fn new(options: Options, wake: impl Fn() + Send + Sync + 'static) -> Assistant {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let started = started.map_or(0, |t| t.as_nanos());
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        Assistant {
            options,
            wake: Arc::new(wake),
            program: None,
            owner: format!("{}-{count}-{started}", std::process::id()),
            conversation: Conversation::default(),
            current: None,
            finishing: vec![],
        }
    }

    /// Counts from the next question. The conversation goes on.
    pub fn set_options(&mut self, options: Options) {
        self.options = options;
    }

    /// Continues the conversation, or starts one if the project is another one than before.
    /// An answer that is still being written is stopped.
    pub fn ask(&mut self, question: &str, context: &Context) {
        self.stop();
        if self.conversation.project != context.project {
            let project = context.project.clone();
            self.conversation = Conversation { project, ..Default::default() };
        }

        let (send, updates) = mpsc::channel();
        let (signals, inbox) = mpsc::channel();
        let wake = self.wake.clone();
        let send = move |update| {
            // Nobody listens any more once the answer is stopped.
            if send.send(update).is_ok() {
                wake();
            }
        };
        let problem = if !context.project.is_dir() {
            Some(format!("The project folder {} does not exist.", context.project.display()))
        } else {
            None
        };
        let program = self.program.clone().or_else(command::find_program);
        let job = program.map(|program| Job {
            program,
            options: self.options.clone(),
            project: context.project.clone(),
            prompt: prompt::question(question, context, &self.options),
            session: self.conversation.session.clone(),
            owner: self.owner.clone(),
        });
        let (own, earlier) = (signals.clone(), std::mem::take(&mut self.finishing));
        let thread = thread::spawn(move || {
            // The conversation must be saved before it can be continued.
            for thread in earlier {
                let _ = thread.join();
            }
            match (problem, job) {
                (Some(problem), _) => send(Update::GiveUp(problem)),
                (None, None) => send(Update::GiveUp(failure::NOT_INSTALLED.into())),
                (None, Some(job)) => process::run(job, &inbox, &own, send),
            }
        });
        self.current = Some(Answer { signals, updates, thread });
    }

    /// Called from the UI thread, never blocks.
    pub fn poll(&mut self) -> Option<Event> {
        loop {
            let update = match self.current.as_ref()?.updates.try_recv() {
                Ok(update) => update,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => {
                    Update::GiveUp("The assistant stopped unexpectedly.".into())
                }
            };
            let last = match update {
                Update::Event(event) => return Some(event),
                Update::GiveUp(reason) => Event::Failed(reason),
                Update::Result { error, total_cost } => {
                    // Claude Code reports the cost of the whole conversation, or 0 if it got nowhere.
                    let before = self.conversation.cost;
                    self.conversation.cost = total_cost.map_or(before, |c| c.max(before));
                    match error {
                        Some(error) => Event::Failed(error),
                        None => Event::Done { cost_usd: total_cost.map(|c| (c - before).max(0.0)) },
                    }
                }
                other => {
                    self.note(other);
                    continue;
                }
            };
            let answer = self.current.take()?;
            self.finishing.push(answer.thread);
            return Some(last);
        }
    }

    fn note(&mut self, update: Update) {
        match update {
            Update::Session(id) => self.conversation.session = Some(id),
            Update::SessionGone => {
                self.conversation.session = None;
                self.conversation.cost = 0.0;
            }
            _ => {}
        }
    }

    /// Cancels the current answer. No more events of it arrive. The conversation can go on.
    pub fn stop(&mut self) {
        let Some(answer) = self.current.take() else { return };
        let _ = answer.signals.send(Signal::Stop);
        // Where to continue may be among the updates nobody has asked for yet.
        for update in answer.updates.try_iter() {
            self.note(update);
        }
        self.finishing.push(answer.thread);
    }

    pub fn is_busy(&self) -> bool {
        self.current.is_some()
    }

    /// Stops the current answer and starts a new conversation with the next question.
    pub fn reset(&mut self) {
        self.stop();
        self.conversation = Conversation::default();
        let (earlier, owner) = (std::mem::take(&mut self.finishing), self.owner.clone());
        if !earlier.is_empty() {
            self.finishing.push(thread::spawn(move || clean_up(earlier, &owner)));
        }
    }
}

/// Waits for the threads, then ends what finished answers left running, such as a server.
fn clean_up(threads: Vec<JoinHandle<()>>, owner: &str) {
    for thread in threads {
        let _ = thread.join();
    }
    process::end_strays(owner);
}

impl Drop for Assistant {
    /// Takes up to two seconds if an answer is being written, since nothing could end the
    /// processes after the app has exited.
    fn drop(&mut self) {
        self.stop();
        let earlier = std::mem::take(&mut self.finishing);
        if !earlier.is_empty() {
            clean_up(earlier, &self.owner);
        }
    }
}
