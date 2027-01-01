//! Signals for a process and everything it started.

use std::{ffi::OsString, process::Command};

/// Every process started for one run inherits this variable, so those that
/// leave the process group can still be found.
const MARKER: &str = "FEATHERITE_RUN";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    End,
    Kill,
}

#[derive(Clone)]
pub struct Marker(OsString);

impl Marker {
    pub fn new() -> Self {
        use std::{
            sync::atomic::{AtomicU32, Ordering::Relaxed},
            time::UNIX_EPOCH,
        };
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let time = UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
        Self(format!("{}-{}-{time}", std::process::id(), NEXT.fetch_add(1, Relaxed)).into())
    }
}

#[cfg(unix)]
pub use unix::*;

#[cfg(unix)]
mod unix {
    use super::*;
    use std::{io, os::fd::AsRawFd, os::unix::process::CommandExt, time::Duration};

    /// Must run on a thread that lives as long as the process: Linux sends
    /// the parent death signal when the starting thread ends.
    pub fn prepare(command: &mut Command, marker: &Marker) {
        command.env(MARKER, &marker.0).process_group(0);
        #[cfg(target_os = "linux")]
        {
            let parent = std::process::id();
            let die_with_parent = move || {
                // SAFETY: both calls are allowed between fork and exec.
                unsafe {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::getppid() as u32 != parent {
                        return Err(io::Error::from_raw_os_error(libc::ESRCH));
                    }
                }
                Ok(())
            };
            // SAFETY: the closure only makes the two calls above.
            unsafe { command.pre_exec(die_with_parent) };
        }
    }

    /// Waits until the process ends, but leaves it as a zombie. Its id, which
    /// is also the id of the group, can't be reused until it is reaped.
    pub fn wait_without_reaping(pid: u32) {
        loop {
            // SAFETY: `info` is plain data that waitid fills in.
            let result = unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT)
            };
            if result == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return;
            }
        }
    }

    pub fn signal_group(leader: u32, signal: Signal) {
        send(-(leader as i32), signal);
    }

    pub fn signal_process(pid: u32, signal: Signal) {
        send(pid as i32, signal);
    }

    fn send(target: i32, signal: Signal) {
        let signal = if signal == Signal::End { libc::SIGTERM } else { libc::SIGKILL };
        // SAFETY: no memory is involved. Fails only if the target is gone.
        unsafe { libc::kill(target, signal) };
    }

    /// Living processes of a run, except its first one. Only Linux can tell.
    pub fn others(leader: u32, marker: &Marker) -> Vec<u32> {
        let own = std::process::id();
        let variable = [MARKER.as_bytes(), b"=", marker.0.as_encoded_bytes()].concat();
        let belongs = |pid: &u32| {
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { return false };
            // The name before the last bracket can contain anything.
            let Some((_, fields)) = stat.rsplit_once(')') else { return false };
            let mut fields = fields.split_ascii_whitespace();
            if matches!(fields.next(), Some("Z" | "X") | None) {
                return false;
            }
            fields.nth(1).and_then(|group| group.parse().ok()) == Some(leader)
                || std::fs::read(format!("/proc/{pid}/environ"))
                    .is_ok_and(|e| e.split(|b| *b == 0).any(|v| v == variable))
        };
        let entries = std::fs::read_dir("/proc").into_iter().flatten().flatten();
        entries
            .filter_map(|e| e.file_name().to_str()?.parse().ok())
            .filter(|pid| *pid != leader && *pid != own)
            .filter(belongs)
            .collect()
    }

    /// Whether reading would return at once: there is data, or the end.
    pub fn readable(pipe: &impl AsRawFd, patience: Duration) -> bool {
        let mut fd = libc::pollfd { fd: pipe.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: `fd` is one valid entry. An error counts as readable, so
        // that the read reports it.
        unsafe { libc::poll(&mut fd, 1, patience.as_millis() as i32) != 0 }
    }
}

#[cfg(windows)]
pub use windows::*;

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{process::Stdio, time::Duration};

    pub fn prepare(command: &mut Command, marker: &Marker) {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.env(MARKER, &marker.0).creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }

    /// The open handle of the process keeps its id from being reused.
    pub fn wait_without_reaping(_pid: u32) {}

    pub fn signal_group(leader: u32, signal: Signal) {
        let mut command = Command::new("taskkill");
        command.args(["/T", "/PID", &leader.to_string()]);
        if signal == Signal::Kill {
            command.arg("/F");
        }
        let _ = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }

    pub fn signal_process(_pid: u32, _signal: Signal) {}

    pub fn others(_leader: u32, _marker: &Marker) -> Vec<u32> {
        Vec::new()
    }

    pub fn readable<T>(_pipe: &T, _patience: Duration) -> bool {
        true
    }
}
