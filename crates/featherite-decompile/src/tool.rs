//! Downloads and runs Vineflower, the decompiler. It is licensed under
//! Apache-2.0 and not part of Featherite.

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use crate::{classes::Family, hash, sources, temp::Folder};

const VERSION: &str = "1.12.0";
/// Published by Maven Central and by the project's GitHub release.
const SHA256: &str = "1dfcfe974395734fa467ce620661c7623d05ba83670de0529b1fbd63ff548b9d";
const MIN_JAVA: u32 = 17;
const TIMEOUT: Duration = Duration::from_secs(30);

pub struct Tool {
    pub file: PathBuf,
    pub sha256: String,
    pub url: String,
    pub curl: PathBuf,
    pub timeout: Duration,
}

/// Why there is no decompiled text. Reads on after "because".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    NoJdk,
    OldJdk(u32),
    NotInstalled,
    Damaged,
    TooSlow(Duration),
    NotStarted(String),
    Failed,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoJdk => f.write_str("there is no JDK to run the decompiler with"),
            Self::OldJdk(version) => {
                write!(f, "the decompiler needs Java {MIN_JAVA} or newer and the JDK is Java {version}")
            }
            Self::NotInstalled => f.write_str("the decompiler is not installed"),
            Self::Damaged => f.write_str("the decompiler file is damaged and has to be installed again"),
            Self::TooSlow(limit) => {
                write!(f, "the decompiler took longer than {} seconds", limit.as_secs())
            }
            Self::NotStarted(error) => write!(f, "the decompiler could not be started ({error})"),
            Self::Failed => f.write_str("the decompiler can't handle this class"),
        }
    }
}

impl Tool {
    pub fn new(folder: &Path) -> Self {
        let name = format!("vineflower-{VERSION}.jar");
        Self {
            file: folder.join(&name),
            sha256: SHA256.to_owned(),
            url: format!("https://repo1.maven.org/maven2/org/vineflower/vineflower/{VERSION}/{name}"),
            curl: "curl".into(),
            timeout: TIMEOUT,
        }
    }

    pub fn check(&self) -> Result<(), Failure> {
        match fs::read(&self.file) {
            Ok(bytes) if hash::hex(&bytes) == self.sha256 => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Failure::NotInstalled),
            _ => Err(Failure::Damaged),
        }
    }

    pub fn install(&self) -> Result<(), String> {
        if self.check().is_ok() {
            return Ok(());
        }
        let folder = self.file.parent().ok_or("The decompiler has no folder to go to.")?;
        fs::create_dir_all(folder).map_err(|e| format!("Could not create {}: {e}", folder.display()))?;
        let part = self.file.with_extension(format!("{}.part", std::process::id()));
        let result = self.download(&part);
        if result.is_err() {
            let _ = fs::remove_file(&part);
        }
        result
    }

    fn download(&self, part: &Path) -> Result<(), String> {
        let output = Command::new(&self.curl)
            // Has to come first. Skips ~/.curlrc, which could turn off checks.
            .arg("--disable")
            .args(["--silent", "--show-error", "--fail", "--location"])
            .args(["--proto", "=https", "--proto-redir", "=https", "--tlsv1.2"])
            .args(["--connect-timeout", "15", "--max-time", "300", "--max-filesize", "20000000"])
            .arg("--output")
            .arg(part)
            .arg(&self.url)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| match e.kind() {
                io::ErrorKind::NotFound => {
                    "Downloading the decompiler needs the program curl, which is not installed.".to_owned()
                }
                _ => format!("Could not start curl: {e}"),
            })?;
        if !output.status.success() {
            let error = String::from_utf8_lossy(&output.stderr);
            return Err(format!("Could not download the decompiler: {}", error.trim()));
        }
        let bytes = fs::read(part).map_err(|e| format!("Could not read the download: {e}"))?;
        if hash::hex(&bytes) != self.sha256 {
            return Err("The downloaded decompiler is not the expected file, so it was deleted.".into());
        }
        fs::rename(part, &self.file).map_err(|e| format!("Could not save the decompiler: {e}"))
    }

    /// Only hands over the class files. The decompiler reads them as data and
    /// never loads them.
    pub fn run(&self, jdk: Option<&Path>, family: &Family) -> Result<String, Failure> {
        let jdk = jdk.ok_or(Failure::NoJdk)?;
        if let Some(version) = java_version(jdk).filter(|v| *v < MIN_JAVA) {
            return Err(Failure::OldJdk(version));
        }
        self.check()?;
        let not_started = |e: io::Error| Failure::NotStarted(e.to_string());
        let folder = Folder::new("decompile").map_err(not_started)?;
        let (input, output) = (folder.path().join("in"), folder.path().join("out"));
        for (name, bytes) in &family.files {
            let path = input.join(format!("{name}.class"));
            fs::create_dir_all(path.parent().unwrap_or(&input)).map_err(not_started)?;
            fs::write(path, bytes).map_err(not_started)?;
        }
        let mut child = self.command(jdk, folder.path(), &input, &output).spawn().map_err(not_started)?;
        let status = wait(&mut child, self.timeout).ok_or(Failure::TooSlow(self.timeout))?;
        let text = fs::read(output.join(format!("{}.java", family.top)));
        match text {
            // A class it can't read at all gives a file with only comments.
            Ok(bytes) if status.success() && bytes.contains(&b'{') => Ok(sources::tidy(&bytes)),
            _ => Err(Failure::Failed),
        }
    }

    fn command(&self, jdk: &Path, temp: &Path, input: &Path, output: &Path) -> Command {
        let mut command = Command::new(jdk.join("bin").join(if cfg!(windows) { "java.exe" } else { "java" }));
        command
            .args(["-Xmx256m", "-XX:+UseSerialGC", "-XX:TieredStopAtLevel=1", "-XX:-UsePerfData"])
            .arg("-Djava.awt.headless=true")
            .arg(format!("-Djava.io.tmpdir={}", temp.display()))
            .arg("-jar")
            .arg(&self.file)
            .args(["--folder", "--log-level=error", "--thread-count=2"])
            // Kotlin classes should come out as Java too.
            .arg("--kt-enable=0")
            .args(["--indent-string=    ", "--preferred-line-length=120"])
            .args(["--dump-bytecode-on-error=0", "--error-message=This could not be decompiled."])
            .arg(input)
            .arg(output)
            .current_dir(temp)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // These can add agents or raise the memory limit.
        for name in ["JAVA_TOOL_OPTIONS", "JDK_JAVA_OPTIONS", "_JAVA_OPTIONS", "CLASSPATH"] {
            command.env_remove(name);
        }
        command
    }
}

/// `None` if the process had to be ended.
fn wait(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    let end = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < end => thread::sleep(Duration::from_millis(15)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// `JAVA_VERSION="21.0.5"`, or `"1.8.0_392"` before Java 9.
fn java_version(jdk: &Path) -> Option<u32> {
    let release = fs::read_to_string(jdk.join("release")).ok()?;
    let version = release.lines().find_map(|l| l.strip_prefix("JAVA_VERSION="))?.trim_matches('"');
    let version = version.strip_prefix("1.").unwrap_or(version);
    version.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_versions() {
        let folder = Folder::new("release").unwrap();
        let version = |text: &str| {
            fs::write(folder.path().join("release"), text).unwrap();
            java_version(folder.path())
        };
        assert_eq!(version("IMPLEMENTOR=\"X\"\nJAVA_VERSION=\"21.0.5\"\n"), Some(21));
        assert_eq!(version("JAVA_VERSION=\"1.8.0_392\""), Some(8));
        assert_eq!(version("JAVA_VERSION=\"26-ea\""), Some(26));
        assert_eq!(version("other"), None);
    }

    #[test]
    fn a_missing_curl_is_explained() {
        let folder = Folder::new("curl").unwrap();
        let mut tool = Tool::new(folder.path());
        tool.curl = folder.path().join("no-curl");
        assert!(tool.install().unwrap_err().contains("needs the program curl"));
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
    }
}
