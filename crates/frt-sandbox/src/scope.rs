//! A running scope, controlled through the files of its cgroup and without starting a program.
//!
//! All functions work on an open handle of the folder. If the scope has ended, its files are gone.
//! That is no error: the functions then return `false` or `None`.

use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crate::Limits;

/// Open handle of the folder of one scope under `/sys/fs/cgroup`.
#[derive(Debug)]
pub struct Scope {
    dir: OwnedFd,
    path: PathBuf,
}

fn has_ended(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ENODEV))
}

fn oom_kills_in(events: &str) -> Option<u64> {
    events
        .lines()
        .find_map(|l| l.strip_prefix("oom_kill ")?.trim().parse().ok())
}

impl Scope {
    pub fn open(path: impl Into<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        let name = CString::new(path.as_os_str().as_encoded_bytes())?;
        let flags = libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        let fd = unsafe { libc::open(name.as_ptr(), flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let dir = unsafe { OwnedFd::from_raw_fd(fd) };
        Ok(Self { dir, path })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn file(&self, name: &str, flags: libc::c_int) -> io::Result<File> {
        let name = CString::new(name)?;
        let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        let fd = unsafe { libc::openat(self.dir.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    fn write(&self, name: &str, value: &str) -> io::Result<bool> {
        let written = self
            .file(name, libc::O_WRONLY)
            .and_then(|mut f| f.write_all(value.as_bytes()));
        match written {
            Ok(()) => Ok(true),
            Err(e) if has_ended(&e) => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn read(&self, name: &str) -> io::Result<Option<String>> {
        let mut text = String::new();
        let read = self
            .file(name, libc::O_RDONLY)
            .and_then(|mut f| f.read_to_string(&mut text));
        match read {
            Ok(_) => Ok(Some(text)),
            Err(e) if has_ended(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Ask the kernel to freeze every process. Usually done within 0.1 ms, see [`Scope::is_frozen`].
    pub fn freeze(&self) -> io::Result<bool> {
        self.write("cgroup.freeze", "1")
    }

    pub fn thaw(&self) -> io::Result<bool> {
        self.write("cgroup.freeze", "0")
    }

    /// Whether every process has stopped. `None` if the scope has ended.
    pub fn is_frozen(&self) -> io::Result<Option<bool>> {
        let events = self.read("cgroup.events")?;
        Ok(events.map(|e| e.lines().any(|l| l == "frozen 1")))
    }

    /// `SIGKILL` for every process, also for a frozen one and for those that are being created.
    pub fn kill(&self) -> io::Result<bool> {
        self.write("cgroup.kill", "1")
    }

    pub fn set_weight(&self, weight: u32) -> io::Result<bool> {
        self.write("cpu.weight", &weight.to_string())
    }

    /// Replace the limits of a running scope. With less memory than it uses now, the kernel may end
    /// a process.
    pub fn set_limits(&self, limits: Limits) -> io::Result<bool> {
        Ok(
            self.write("memory.max", &limits.memory_max_bytes.to_string())?
                && self.write("pids.max", &limits.tasks_max.to_string())?
                && self.set_weight(limits.cpu_weight)?,
        )
    }

    /// How many processes of the scope the kernel has killed because of too little memory. `None` if
    /// the scope has ended.
    pub fn oom_kills(&self) -> io::Result<Option<u64>> {
        Ok(self
            .read("memory.events")?
            .as_deref()
            .and_then(oom_kills_in))
    }

    /// The same for the whole slice. It still counts scopes that have ended.
    pub fn slice_oom_kills(&self) -> Option<u64> {
        let events = self.path.parent()?.join("memory.events");
        oom_kills_in(&std::fs::read_to_string(events).ok()?)
    }

    /// Wait until systemd has removed the scope, which it does about 10 ms after the last process
    /// has ended.
    pub fn wait_gone(&self, timeout: Duration) -> io::Result<()> {
        let deadline = Instant::now() + timeout;
        while self.read("cgroup.events")?.is_some() {
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("{} did not end", self.path.display()),
                ));
            }
            thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::systemd::{StdioMode, spawn_in_scope, unique_unit_name};

    #[test]
    fn a_scope_can_be_frozen_limited_and_killed_and_ends_without_an_error() {
        let args = ["-c", "while :; do :; done"].map(Into::into);
        let mut child = spawn_in_scope(
            &unique_unit_name("scope-test"),
            Limits::APP_DEFAULT,
            Path::new("/bin/sh"),
            &args,
            &[],
            StdioMode::Null,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while child.scope().is_none() {
            assert!(Instant::now() < deadline, "systemd-run made no scope");
            thread::sleep(Duration::from_millis(1));
        }
        // Dropping the child must not be what ends the scope below.
        let scope = Scope::open(child.scope().unwrap().path()).unwrap();
        let used = || {
            let stat = scope.read("cpu.stat").unwrap().unwrap();
            stat.lines().next().unwrap().to_owned()
        };
        let frozen = |wanted| {
            while scope.is_frozen().unwrap() != Some(wanted) {
                assert!(Instant::now() < deadline, "expected frozen = {wanted}");
            }
        };

        assert_eq!(scope.is_frozen().unwrap(), Some(false));
        assert!(scope.freeze().unwrap());
        frozen(true);
        let before = used();
        thread::sleep(Duration::from_millis(50));
        assert_eq!(used(), before, "a frozen loop used the processor");
        assert!(scope.thaw().unwrap());
        frozen(false);
        while used() == before {
            assert!(Instant::now() < deadline, "the loop does not go on");
        }

        let limits = Limits {
            memory_max_bytes: 64 << 20,
            tasks_max: 5,
            cpu_weight: 10,
        };
        assert!(scope.set_limits(limits).unwrap());
        for (file, value) in [
            ("memory.max", "67108864"),
            ("pids.max", "5"),
            ("cpu.weight", "10"),
        ] {
            assert_eq!(scope.read(file).unwrap().unwrap().trim(), value, "{file}");
        }
        assert_eq!(scope.oom_kills().unwrap(), Some(0));
        assert!(scope.slice_oom_kills().is_some());

        assert!(scope.freeze().unwrap());
        frozen(true);
        assert!(!child.has_exited(Duration::ZERO).unwrap());
        assert!(scope.kill().unwrap());
        assert!(child.has_exited(Duration::from_secs(3)).unwrap());
        scope.wait_gone(Duration::from_secs(3)).unwrap();

        assert!(!scope.kill().unwrap());
        assert!(!scope.freeze().unwrap());
        assert!(!scope.thaw().unwrap());
        assert!(!scope.set_limits(limits).unwrap());
        assert_eq!(scope.is_frozen().unwrap(), None);
        assert_eq!(scope.oom_kills().unwrap(), None);
        child.stop().unwrap();
    }
}
