//! The log and crash reports of a project, readable while the IDE is not running.

use std::{
    backtrace::Backtrace,
    fmt::Write as _,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write as _},
    panic::{self, PanicHookInfo},
    path::{Path, PathBuf},
    process,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex, PoisonError, RwLock,
    },
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::paths::{private_folder, Dirs};

const MAX_LOG: u64 = 1024 * 1024;
const MAX_MESSAGE: usize = 2000;
const MAX_CRASH: u64 = 64 * 1024;
/// One panic often causes others. The first ones show the cause.
const MAX_REPORTS: usize = 5;

static CURRENT: RwLock<Option<Arc<Log>>> = RwLock::new(None);

/// Opens the log of this project. Until then, nothing is logged.
pub fn init(project: &Path) -> io::Result<()> {
    let log = Log::open(&Dirs::from_env()?, project)?;
    *CURRENT.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(log));
    write("info", &format!("Featherite {} started", env!("CARGO_PKG_VERSION")));
    Ok(())
}

/// Adds one line to the log. Never pass the contents of files.
pub fn write(level: &str, message: &str) {
    if let Some(log) = current() {
        // A full disk must not stop the IDE.
        let _ = log.write(level, message);
    }
}

/// Writes a crash report for every panic, then calls the hook that was there before.
pub fn install_panic_hook() {
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        if let Some(log) = current() {
            let _ = log.crash(info);
        }
        previous(info);
    }));
}

/// The last `lines` lines of the log, and the last crash report.
pub fn recent(project: &Path, lines: usize) -> io::Result<String> {
    recent_in(&Dirs::from_env()?, project, lines)
}

fn current() -> Option<Arc<Log>> {
    // `try_read`, because a panic may happen while the lock is held.
    CURRENT.try_read().ok()?.clone()
}

struct Log {
    folder: PathBuf,
    writing: Mutex<()>,
    reports: AtomicUsize,
}

impl Log {
    fn open(dirs: &Dirs, project: &Path) -> io::Result<Self> {
        let folder = dirs.logs(project)?;
        private_folder(&folder)?;
        Ok(Self { folder, writing: Mutex::new(()), reports: AtomicUsize::new(0) })
    }

    fn write(&self, level: &str, message: &str) -> io::Result<()> {
        let _guard = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let path = self.folder.join("ide.log");
        if fs::metadata(&path).is_ok_and(|m| m.len() > MAX_LOG) {
            fs::rename(&path, self.folder.join("ide.old.log"))?;
        }
        let message: String = message.chars().take(MAX_MESSAGE).collect();
        let line = format!("{} {level}: {}\n", now(), message.replace(['\n', '\r'], " | "));
        private_file(&path, false)?.write_all(line.as_bytes())
    }

    fn crash(&self, info: &PanicHookInfo) -> io::Result<()> {
        let earlier = self.reports.fetch_add(1, Ordering::Relaxed);
        if earlier >= MAX_REPORTS {
            return Ok(());
        }
        let message = without_source_text(info.payload_as_str().unwrap_or("unknown panic"));
        let place = info.location().map_or("an unknown place".into(), ToString::to_string);
        let mut report = String::new();
        let _ = write!(
            report,
            "Featherite {} crashed at {}\nProcess: {}\nThread: {}\nMessage: {message}\nLocation: {place}\n\n{}\n\n",
            env!("CARGO_PKG_VERSION"),
            now(),
            process::id(),
            thread::current().name().unwrap_or("unnamed"),
            Backtrace::force_capture(),
        );
        private_file(&self.folder.join("crash.txt"), earlier == 0)?.write_all(report.as_bytes())?;
        self.write("crash", &format!("{message} at {place}"))
    }
}

/// Slicing panics quote the text they failed on, which can be the user's code.
fn without_source_text(message: &str) -> String {
    let quotes_text = ["byte index", "char boundary", "when slicing", "out of bounds of `"];
    match message.find('`') {
        Some(at) if quotes_text.iter().any(|q| message.contains(q)) => {
            format!("{}(text left out)", &message[..at])
        }
        _ => message.chars().take(MAX_MESSAGE).collect(),
    }
}

fn private_file(path: &Path, empty: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true);
    if empty {
        options.write(true).truncate(true);
    } else {
        options.append(true);
    }
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

pub(crate) fn recent_in(dirs: &Dirs, project: &Path, lines: usize) -> io::Result<String> {
    let folder = dirs.logs(project)?;
    let mut text = read(&folder.join("ide.old.log"), 2 * MAX_LOG)?.unwrap_or_default();
    text.push_str(&read(&folder.join("ide.log"), 2 * MAX_LOG)?.unwrap_or_default());
    let all: Vec<&str> = text.lines().collect();
    let last = all[all.len().saturating_sub(lines)..].join("\n");

    let mut out = format!("Log in {}\n", folder.display());
    out.push_str(if all.is_empty() { "Nothing logged yet" } else { &last });
    match read(&folder.join("crash.txt"), MAX_CRASH)? {
        Some(crash) => {
            out.push_str("\n\nLast crash report\n");
            out.push_str(crash.trim_end());
        }
        None => out.push_str("\n\nNo crash was recorded"),
    }
    Ok(out)
}

/// The first line of the last crash report.
#[cfg(unix)]
pub(crate) fn last_crash(dirs: &Dirs, project: &Path) -> Option<String> {
    let text = read(&dirs.logs(project).ok()?.join("crash.txt"), MAX_CRASH).ok()??;
    text.lines().next().map(str::to_owned)
}

fn read(path: &Path, limit: u64) -> io::Result<Option<String>> {
    let file = match File::open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        file => file?,
    };
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes)?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

fn now() -> String {
    timestamp(SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs())
}

/// UTC, like `2027-01-31T12:00:00Z`.
fn timestamp(seconds: u64) -> String {
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // Counts in years that start in March, so the leap day comes last.
    let z = days + 719_468;
    let (era, day_of_era) = (z / 146_097, z % 146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month + 2) / 5 + 1;
    let (month, next_year) = if month < 10 { (month + 3, 0) } else { (month - 9, 1) };
    let year = era * 400 + year_of_era + next_year;
    let (h, m, s) = (rest / 3600, rest / 60 % 60, rest % 60);
    format!("{year}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Temp;

    #[test]
    fn times_are_readable() {
        assert_eq!(timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(timestamp(951_782_399), "2000-02-28T23:59:59Z");
        assert_eq!(timestamp(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(timestamp(1_798_761_599), "2026-12-31T23:59:59Z");
        assert_eq!(timestamp(1_798_761_600), "2027-01-01T00:00:00Z");
    }

    #[test]
    fn shows_the_last_lines() {
        let temp = Temp::new();
        let (dirs, project) = (temp.dirs(), temp.project());
        assert!(recent_in(&dirs, &project, 5).unwrap().contains("Nothing logged yet"));

        let log = Log::open(&dirs, &project).unwrap();
        for i in 0..5 {
            log.write("info", &format!("line {i}\nsecond")).unwrap();
        }
        let text = recent_in(&dirs, &project, 2).unwrap();
        assert!(!text.contains("line 2"), "{text}");
        assert!(text.contains("info: line 3 | second\n"), "{text}");
        assert!(text.contains("line 4") && text.contains("No crash was recorded"));
    }

    #[test]
    fn a_full_log_is_replaced_but_still_read() {
        let temp = Temp::new();
        let (dirs, project) = (temp.dirs(), temp.project());
        let log = Log::open(&dirs, &project).unwrap();
        let old = "old line\n".repeat(MAX_LOG as usize / 9 + 1);
        fs::write(log.folder.join("ide.log"), old).unwrap();
        log.write("info", "new line").unwrap();
        assert!(fs::metadata(log.folder.join("ide.log")).unwrap().len() < 100);
        let text = recent_in(&dirs, &project, 2).unwrap();
        assert!(text.contains("old line\n") && text.contains("new line"), "{text}");
    }

    #[test]
    fn code_in_panic_messages_is_left_out() {
        let code = String::from("class é Secret");
        let failures: [fn(&str) -> &str; 3] = [|s| &s[..7], |s| &s[..99], |s| {
            let (from, to) = (5, 2);
            &s[from..to]
        }];
        for slice in failures {
            let panic = panic::catch_unwind(|| slice(&code).len()).unwrap_err();
            let message = panic.downcast_ref::<String>().unwrap();
            let clean = without_source_text(message);
            assert!(!clean.contains("Secret"), "{message} became {clean}");
        }
        assert_eq!(without_source_text("no field `a` here"), "no field `a` here");
    }
}
