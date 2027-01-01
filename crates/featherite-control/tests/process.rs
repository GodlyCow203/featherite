//! Tests with real processes. This program plays all the parts: run by cargo it
//! is the test, with `--mcp` it is the MCP server, and with a folder it is an IDE
//! without a window. `ide_start` starts the current program, so it finds the IDE.

#[cfg(unix)]
fn main() {
    unix::main();
}

#[cfg(not(unix))]
fn main() {}

#[cfg(unix)]
mod unix {
    use std::{
        env, fs,
        io::{BufRead, BufReader, Write},
        panic,
        path::{Path, PathBuf},
        process::{self, Child, ChildStdout, Command, Output, Stdio},
        thread,
        time::{Duration, Instant},
    };

    use featherite_control::{log, mcp, CommandSpec, Risk, Server};
    use serde_json::{json, Value};

    const NO_DISPLAY: &str = "FEATHERITE_TEST_NO_DISPLAY";

    pub fn main() {
        let args: Vec<_> = env::args_os().skip(1).collect();
        let folder = args.last().map(PathBuf::from).filter(|p| p.is_absolute() && p.is_dir());
        match (args.first().and_then(|a| a.to_str()), folder) {
            (Some("--mcp"), Some(project)) => mcp::run_stdio(&project).unwrap(),
            (Some("--crash"), Some(project)) => crash(&project),
            (_, Some(project)) => ide(&project),
            _ => {
                let tests: [(&str, fn()); 3] = [
                    ("a_panic_leaves_a_report", a_panic_leaves_a_report),
                    ("an_ai_can_start_and_rescue_the_ide", an_ai_can_start_and_rescue_the_ide),
                    ("a_failed_start_is_explained", a_failed_start_is_explained),
                ];
                for (name, test) in tests {
                    test();
                    println!("test {name} ... ok");
                }
            }
        }
    }

    fn ide(project: &Path) {
        if env::var_os(NO_DISPLAY).is_some() {
            eprintln!("could not open a window");
            process::exit(1);
        }
        log::init(project).unwrap();
        log::install_panic_hook();
        let specs = ["app.quit", "app.crash", "app.freeze"].map(|id| CommandSpec {
            id: id.into(),
            title: id.into(),
            description: id.into(),
            params: json!({}),
            risk: Risk::Run,
        });
        let server = Server::start(project, specs.to_vec(), || {}).unwrap();
        // Ends by itself if a failed test left it behind.
        while project.exists() {
            if let Some(call) = server.poll() {
                match call.id.as_str() {
                    "app.quit" => return call.reply(Ok("Bye".into())),
                    "app.crash" => panic!("the test wanted this"),
                    _ => {
                        call.reply(Ok(Value::Null));
                        while project.exists() {
                            thread::sleep(Duration::from_millis(20));
                        }
                    }
                }
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn crash(project: &Path) {
        panic::set_hook(Box::new(|_| println!("previous hook")));
        log::install_panic_hook();
        log::init(project).unwrap();
        for i in 0..7 {
            let worker = thread::Builder::new().name("worker".into());
            let _ = worker.spawn(move || panic!("number {i}")).unwrap().join();
        }
    }

    struct Place(PathBuf);

    impl Place {
        fn new(name: &str) -> Self {
            let path = env::temp_dir().join(format!("fcp-{}-{name}", process::id()));
            fs::create_dir_all(path.join("project")).unwrap();
            Self(path)
        }

        fn project(&self) -> PathBuf {
            self.0.join("project")
        }

        fn command(&self, mode: &str) -> Command {
            let mut command = Command::new(env::current_exe().unwrap());
            command.arg(mode).arg(self.project());
            command.env("XDG_RUNTIME_DIR", &self.0).env("XDG_STATE_HOME", self.0.join("state"));
            command
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct Ai {
        process: Child,
        output: BufReader<ChildStdout>,
        last_id: u64,
    }

    impl Ai {
        fn connect(command: &mut Command) -> Self {
            let mut process = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            let output = BufReader::new(process.stdout.take().unwrap());
            let mut ai = Self { process, output, last_id: 0 };
            ai.ask("initialize", json!({ "protocolVersion": "2025-11-25" }));
            ai
        }

        fn ask(&mut self, method: &str, params: Value) -> Value {
            self.last_id += 1;
            let request = json!({ "jsonrpc": "2.0", "id": self.last_id, "method": method, "params": params });
            writeln!(self.process.stdin.as_ref().unwrap(), "{request}").unwrap();
            let mut line = String::new();
            self.output.read_line(&mut line).unwrap();
            let mut answer: Value = serde_json::from_str(&line).expect("stdout carries only JSON");
            assert_eq!(answer["id"], self.last_id, "{answer}");
            answer["result"].take()
        }

        /// The text of the result, as an error if the tool failed.
        fn call(&mut self, tool: &str) -> Result<String, String> {
            let result = self.ask("tools/call", json!({ "name": tool, "arguments": {} }));
            let text = result["content"][0]["text"].as_str().unwrap().to_owned();
            if result["isError"] == true {
                Err(text)
            } else {
                Ok(text)
            }
        }

        fn status(&mut self) -> Value {
            serde_json::from_str(&self.call("ide_status").unwrap()).unwrap()
        }

        fn status_becomes(&mut self, state: &str) -> Value {
            let end = Instant::now() + Duration::from_secs(10);
            loop {
                let status = self.status();
                if status["state"] == state {
                    return status;
                }
                assert!(Instant::now() < end, "still {status}");
                thread::sleep(Duration::from_millis(10));
            }
        }

        fn leave(mut self) {
            drop(self.process.stdin.take());
            assert!(self.process.wait().unwrap().success());
        }
    }

    fn a_panic_leaves_a_report() {
        let place = Place::new("crash");
        let Output { stdout, status, .. } = place.command("--crash").output().unwrap();
        assert!(status.success());
        assert_eq!(String::from_utf8(stdout).unwrap(), "previous hook\n".repeat(7));

        let logs = Ai::connect(&mut place.command("--mcp")).call("ide_logs").unwrap();
        for part in ["Thread: worker", "Message: number 0", "Location: ", "process.rs:", "number 4"] {
            assert!(logs.contains(part), "{part} is missing in {logs}");
        }
        assert!(logs.contains("unix::crash"), "the backtrace names functions: {logs}");
        assert!(!logs.contains("number 5"), "only the first reports are kept");
    }

    fn an_ai_can_start_and_rescue_the_ide() {
        let place = Place::new("rescue");
        let mut ai = Ai::connect(&mut place.command("--mcp"));
        assert_eq!(ai.status()["state"], "not running");

        assert!(ai.call("ide_start").unwrap().contains("is running"));
        let running = ai.status();
        assert_eq!((&running["state"], &running["last_crash"]), (&json!("running"), &Value::Null));
        assert!(ai.call("ide_start").unwrap().contains("already"));

        ai.call("app_crash").unwrap_err();
        let crashed = ai.status_becomes("not running");
        assert!(crashed["last_crash"].as_str().unwrap().contains("crashed at"));
        assert!(ai.call("ide_logs").unwrap().contains("the test wanted this"));

        ai.call("ide_start").unwrap();
        assert_eq!(ai.call("app_freeze").unwrap(), "Done");
        let frozen = ai.status();
        assert_eq!(frozen["state"], "not answering");
        let pid = frozen["pid"].as_u64().unwrap().to_string();
        assert!(ai.call("ide_start").unwrap_err().contains(&pid));
        assert!(Command::new("kill").args(["-9", &pid]).status().unwrap().success());
        ai.status_becomes("not running");

        ai.call("ide_start").unwrap();
        ai.leave();
        // The IDE stays open when the AI goes away.
        let mut ai = Ai::connect(&mut place.command("--mcp"));
        assert_eq!(ai.status()["state"], "running");
        assert_eq!(ai.call("app_quit").unwrap(), "Bye");
        ai.status_becomes("not running");
        ai.leave();
    }

    fn a_failed_start_is_explained() {
        let place = Place::new("fail");
        let mut ai = Ai::connect(place.command("--mcp").env(NO_DISPLAY, "1"));
        let error = ai.call("ide_start").unwrap_err();
        assert!(error.contains("could not open a window"), "{error}");
        ai.leave();
    }
}
