//! Starts real programs. Run with `JAVA_HOME=... cargo test -- --ignored`.

use std::{env, fs, net::TcpListener, path::PathBuf, sync::mpsc, time::Duration};

use featherite_build::{
    diagnostics::stack_frame,
    process::{Event, Process},
    run::{command, detect},
};

struct Project(PathBuf);

impl Project {
    fn new(name: &str, source: &str) -> Self {
        let folder = env::temp_dir().join(format!("featherite-java-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("Hello.java"), source).unwrap();
        Self(folder)
    }

    fn start(&self, debug_port: Option<u16>) -> (Process, mpsc::Receiver<()>) {
        let jdk = PathBuf::from(env::var_os("JAVA_HOME").expect("JAVA_HOME is set"));
        let config = &detect(&self.0)[0];
        let command = command(config, &self.0, Some(&jdk), &[], debug_port).unwrap();
        let (tx, woken) = mpsc::channel();
        (Process::start(command, move || _ = tx.send(())), woken)
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Reads until a line contains `text`, or to the end.
fn read_until(process: &mut Process, woken: &mpsc::Receiver<()>, text: &str) -> (Vec<String>, Option<i32>) {
    let mut lines = Vec::new();
    loop {
        while let Some(event) = process.poll() {
            match event {
                Event::Line { text: line, .. } => {
                    lines.push(line);
                    if !text.is_empty() && lines.last().unwrap().contains(text) {
                        return (lines, None);
                    }
                }
                Event::Exited { code } => return (lines, code),
                Event::Failed(e) => panic!("{e}"),
            }
        }
        woken.recv_timeout(Duration::from_secs(60)).expect("Java answers");
    }
}

#[test]
#[ignore = "needs a JDK in JAVA_HOME"]
fn a_program_reads_input_and_its_crash_links_to_the_code() {
    let source = "class Hello {\n  public static void main(String[] a) {\n    \
                  var name = new java.util.Scanner(System.in).nextLine();\n    \
                  System.out.println(\"Hi \" + name);\n    throw new IllegalStateException();\n  }\n}\n";
    let project = Project::new("input", source);
    let (mut process, woken) = project.start(None);
    process.send_line("Ada");
    let (lines, code) = read_until(&mut process, &woken, "");
    assert!(lines.iter().any(|l| l == "Hi Ada"), "{lines:?}");
    let frame = lines.iter().find_map(|l| stack_frame(l));
    assert_eq!(frame, Some(("Hello".into(), "Hello.java".into(), 5)));
    assert_eq!(code, Some(1));
}

#[test]
#[ignore = "needs a JDK in JAVA_HOME"]
fn a_debugged_program_waits_for_the_debugger() {
    let source = "class Hello { public static void main(String[] a) { System.out.println(\"ran\"); } }";
    let project = Project::new("debug", source);
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let (mut process, woken) = project.start(Some(port));
    let (lines, _) = read_until(&mut process, &woken, "Listening for transport dt_socket");
    assert!(lines.last().unwrap().contains(&port.to_string()), "{lines:?}");
    process.stop();
    let (lines, _) = read_until(&mut process, &woken, "");
    assert!(!lines.iter().any(|l| l == "ran"), "{lines:?}");
}
