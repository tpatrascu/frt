//! Contents that go from one program to another: with the clipboard, or with the pointer.
//!
//! Between programs they go through a pipe, and the other end may be slow, or never finish. So each of
//! them has a thread of its own for as long as it takes, and no window waits for that.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use frt_ipc::handle::{
    Handle, MAX_REGION_BYTES, REGION_REQUIRED_SEALS, RegionFd, add_seals, create_memfd,
};
use frt_ipc::{ServiceHandle, WritableStaging};

/// More than this at a time is a mistake or an attack.
const MAX_THREADS: usize = 8;
/// Then it is given up, wherever it is.
pub const PATIENCE: Duration = Duration::from_secs(5);
const STEP: usize = 256 * 1024;
/// A copy of less is made at once.
const SMALL: u64 = 256 * 1024;

/// The names of plain text, the best one first.
const TEXTS: [&str; 5] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
    "TEXT",
];
/// The addresses of files, one in each line.
pub const FILES: &str = "text/uri-list";

/// What was copied. Nobody can change it anymore, and all copies of it share its memory.
#[derive(Debug)]
pub struct Content {
    pub kinds: Vec<String>,
    memory: RegionFd,
}

impl Content {
    pub fn length(&self) -> u64 {
        self.memory.size()
    }

    pub fn memory(&self) -> io::Result<RegionFd> {
        self.memory.try_clone()
    }
}

/// The best of these kinds for an app, by its place in the list.
///
/// The app does not say what it can read, because then it would have to be told what there is. It gets
/// text if there is any, and otherwise whatever the other program likes best.
pub fn best(kinds: &[String]) -> Option<usize> {
    let mut texts = TEXTS.iter();
    let text = texts.find_map(|text| kinds.iter().position(|it| it.eq_ignore_ascii_case(text)));
    text.or_else(|| kinds.iter().position(|it| it.starts_with("image/png")))
        .or_else(|| kinds.iter().position(|it| it.contains('/')))
}

/// The name that apps know it by.
pub fn name(kind: &str) -> &str {
    let is_text = TEXTS.iter().any(|text| kind.eq_ignore_ascii_case(text));
    if is_text { TEXTS[0] } else { kind }
}

/// All names under which other programs look for this.
pub fn names(kinds: &[String]) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for kind in kinds {
        let is_text = TEXTS.iter().any(|text| kind.eq_ignore_ascii_case(text));
        let texts: &[&str] = if is_text { &TEXTS } else { &[] };
        let own = (!is_text).then_some(kind.as_str());
        for name in texts.iter().copied().chain(own) {
            if !all.iter().any(|it| it == name) {
                all.push(name.into());
            }
        }
    }
    all
}

/// Something is there completely, or not at all.
pub struct Arrived<T> {
    pub why: T,
    pub content: Option<Content>,
}

/// The threads. Those that are still at work when this is dropped end by themselves.
pub struct Carrier<T> {
    wake: ServiceHandle,
    done: mpsc::Receiver<Option<Arrived<T>>>,
    say: mpsc::Sender<Option<Arrived<T>>>,
    running: usize,
}

impl<T: Send + 'static> Carrier<T> {
    pub fn new(wake: ServiceHandle) -> Self {
        let (say, done) = mpsc::channel();
        Self {
            wake,
            done,
            say,
            running: 0,
        }
    }

    pub fn take(&mut self) -> Option<Arrived<T>> {
        while let Ok(done) = self.done.try_recv() {
            self.running -= 1;
            if done.is_some() {
                return done;
            }
        }
        None
    }

    /// Returns false if there are too many already.
    fn start(&mut self, work: impl FnOnce() -> Option<Arrived<T>> + Send + 'static) -> bool {
        if self.running == MAX_THREADS {
            return false;
        }
        let (say, wake) = (self.say.clone(), self.wake.clone());
        let started = thread::Builder::new()
            .name("frt-shell-carry".into())
            .spawn(move || {
                _ = say.send(work());
                wake.wake();
            });
        self.running += usize::from(started.is_ok());
        started.is_ok()
    }

    /// Read what another program sends, until it closes its end. Returns false if that cannot begin.
    pub fn receive(&mut self, why: T, kind: String, from: OwnedFd) -> bool {
        self.start(move || {
            let memory = read(from, Instant::now() + PATIENCE);
            let content = memory.map(|memory| Content {
                kinds: vec![kind],
                memory,
            });
            Some(Arrived {
                why,
                content: content.ok(),
            })
        })
    }

    /// Give it to another program.
    pub fn send(&mut self, content: &Content, to: OwnedFd) {
        if let Ok(memory) = content.memory() {
            self.start(move || {
                // It has gone away, or does not read. That is its own problem.
                _ = write(&memory, to, Instant::now() + PATIENCE);
                None
            });
        }
    }

    /// Take the first bytes out of a buffer, to which the app can still write. Returns it if that is
    /// done already.
    pub fn copy(
        &mut self,
        why: T,
        kinds: Vec<String>,
        buffer: Arc<WritableStaging>,
        length: u64,
    ) -> Option<Arrived<T>> {
        let work = move || {
            let memory = copy(&buffer, length);
            let content = memory.map(|memory| Content { kinds, memory });
            Some(Arrived {
                why,
                content: content.ok(),
            })
        };
        if length <= SMALL {
            return work();
        }
        self.start(work);
        None
    }
}

/// A text of ours.
pub fn text(text: &str) -> io::Result<Content> {
    let mut to = File::from(create_memfd(c"frt-content", 0)?);
    to.write_all(text.as_bytes())?;
    Ok(Content {
        kinds: names(&[TEXTS[0].into()]),
        memory: seal(to)?,
    })
}

/// Whether programs call plain text like this.
pub fn is_text(kind: &str) -> bool {
    name(kind) == TEXTS[0]
}

/// Nobody can change it from now on.
fn seal(file: File) -> io::Result<RegionFd> {
    add_seals(file.as_fd(), REGION_REQUIRED_SEALS)?;
    let region = RegionFd::from_received(file.into());
    region.map_err(|err| io::Error::other(err.to_string()))
}

fn copy(from: &WritableStaging, length: u64) -> io::Result<RegionFd> {
    let mut to = File::from(create_memfd(c"frt-content", 0)?);
    let bytes = from.as_slice().get(..length as usize);
    to.write_all(bytes.ok_or(io::ErrorKind::InvalidInput)?)?;
    seal(to)
}

/// Wait until something can be done with it. A pipe that was closed counts as well.
fn wait(pipe: &impl AsRawFd, what: i16, until: Instant) -> io::Result<()> {
    loop {
        let rest = until.saturating_duration_since(Instant::now());
        if rest.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let mut poll = libc::pollfd {
            fd: pipe.as_raw_fd(),
            events: what,
            revents: 0,
        };
        // SAFETY: `poll` is one entry, and it lives until the call returns.
        match unsafe { libc::poll(&mut poll, 1, rest.as_millis() as i32 + 1) } {
            0 => {}
            1.. => return Ok(()),
            _ => {
                let err = io::Error::last_os_error();
                if err.kind() != io::ErrorKind::Interrupted {
                    return Err(err);
                }
            }
        }
    }
}

fn no_waiting(pipe: &OwnedFd) -> io::Result<()> {
    let number = pipe.as_raw_fd();
    // SAFETY: the pipe is open, and only its flags change.
    let done = unsafe {
        let flags = libc::fcntl(number, libc::F_GETFL);
        flags >= 0 && libc::fcntl(number, libc::F_SETFL, flags | libc::O_NONBLOCK) == 0
    };
    if done {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn read(from: OwnedFd, until: Instant) -> io::Result<RegionFd> {
    no_waiting(&from)?;
    let mut from = File::from(from);
    let mut to = File::from(create_memfd(c"frt-content", 0)?);
    let mut step = vec![0; STEP];
    let mut length = 0;
    loop {
        wait(&from, libc::POLLIN, until)?;
        match from.read(&mut step) {
            Ok(0) => break,
            Ok(count) => {
                length += count as u64;
                if length > MAX_REGION_BYTES {
                    return Err(io::ErrorKind::FileTooLarge.into());
                }
                to.write_all(&step[..count])?;
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    seal(to)
}

fn write(memory: &RegionFd, to: OwnedFd, until: Instant) -> io::Result<()> {
    no_waiting(&to)?;
    let from = File::from(memory.as_fd().try_clone_to_owned()?);
    let mut to = File::from(to);
    let mut step = vec![0; STEP];
    let mut at = 0;
    while at < memory.size() {
        let count = STEP.min((memory.size() - at) as usize);
        from.read_exact_at(&mut step[..count], at)?;
        wait(&to, libc::POLLOUT, until)?;
        match to.write(&step[..count]) {
            Ok(done) => at += done as u64,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

/// Two ends of a pipe: the first one reads.
pub fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let (from, to) = io::pipe()?;
    Ok((from.into(), to.into()))
}

/// The addresses in a list of files, at most this many.
pub fn files(list: &[u8], most: usize) -> Vec<String> {
    let text = String::from_utf8_lossy(list);
    let lines = text.lines().map(str::trim);
    let files = lines.filter(|line| line.starts_with("file://"));
    files.map(str::to_owned).take(most).collect()
}

/// Everything in it. For lists of files, which are short.
pub fn bytes(content: &Content, most: u64) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; content.length().min(most) as usize];
    let file = File::from(content.memory.as_fd().try_clone_to_owned()?);
    file.read_exact_at(&mut bytes, 0)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(kinds: &[&str]) -> Vec<String> {
        kinds.iter().map(|kind| (*kind).to_owned()).collect()
    }

    #[test]
    fn text_comes_before_everything_else() {
        let kinds = list(&["text/html", "image/png", "text/plain", "UTF8_STRING"]);
        assert_eq!(best(&kinds), Some(3));
        assert_eq!(name(&kinds[3]), "text/plain;charset=utf-8");
        assert_eq!(best(&list(&["image/bmp", "image/png"])), Some(1));
        assert_eq!(
            best(&list(&["SAVE_TARGETS", "application/x-rows"])),
            Some(1)
        );
        assert_eq!(best(&list(&["SAVE_TARGETS"])), None);
    }

    #[test]
    fn other_programs_find_text_by_all_of_its_names() {
        let all = names(&list(&["text/plain", "application/x-rows"]));
        assert_eq!(all.len(), 6);
        assert!(all.contains(&"UTF8_STRING".into()) && all.contains(&"application/x-rows".into()));
    }

    #[test]
    fn a_large_content_goes_through_a_pipe() {
        let (from, to) = pipe().unwrap();
        let sent: Vec<u8> = (0..3_000_000u32).map(|at| (at % 251) as u8).collect();
        let mut file = File::from(create_memfd(c"test", 0).unwrap());
        file.write_all(&sent).unwrap();
        let memory = seal(file).unwrap();
        let until = Instant::now() + PATIENCE;
        let writer = thread::spawn(move || write(&memory, to, until));
        let memory = read(from, until).unwrap();
        writer.join().unwrap().unwrap();
        let content = Content {
            kinds: Vec::new(),
            memory,
        };
        assert!(bytes(&content, u64::MAX).unwrap() == sent);
    }

    #[test]
    fn whoever_never_finishes_is_given_up() {
        let (from, _to) = pipe().unwrap();
        let start = Instant::now();
        let done = read(from, start + Duration::from_millis(50));
        assert_eq!(done.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn only_files_of_this_computer_are_taken() {
        let list = b"# from the file manager\r\nfile:///home/a%20b.csv\r\nhttps://example.org/\r\n";
        assert_eq!(files(list, 10), ["file:///home/a%20b.csv"]);
    }
}
