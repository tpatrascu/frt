//! Whether the computer runs out of memory. The kernel reports the time that processes wait for
//! memory, and wakes the loop up when that is too long.
//!
//! What a normal user can get from it has limits, measured in step B3:
//! - The shortest window is 2 s, so a fast growth is not reported in time. [`Memory::is_very_low`]
//!   is for the moments at which the loop is awake anyway.
//! - A group that is only over its own limit counts too. So the available memory must also be low.
//! - A new trigger can fire once or twice for no reason. The total in the same file shows that.
//! - Removing a trigger blocks for about 5 ms, sometimes 12 ms. The loop must not wait for that.

use std::fs::{self, File};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::thread;

/// Waiting for so long within [`WINDOW_US`] wakes up the loop. With 10%, even a group that did
/// nothing but load the same pages again caused no event.
const STALL_US: u64 = WINDOW_US / 100;
/// The shortest one without administrator rights.
const WINDOW_US: u64 = 2_000_000;

/// Percent of the whole memory that is still available.
const LOW: u64 = 10;
const VERY_LOW: u64 = 5;

struct Trigger {
    file: File,
    /// The total at the last event.
    total_us: u64,
}

pub(crate) struct Memory {
    pressure: PathBuf,
    info: PathBuf,
    trigger: Option<Trigger>,
    /// This kernel has no such file. Trying once is enough.
    failed: bool,
}

/// The first number after `name`.
fn number(text: &str, name: &str) -> Option<u64> {
    let rest = text.split_once(name)?.1;
    rest.split_whitespace().next()?.parse().ok()
}

fn is_below(info: &str, percent: u64) -> bool {
    let all = number(info, "MemTotal:");
    let available = number(info, "MemAvailable:");
    matches!((all, available), (Some(all), Some(a)) if a * 100 < all * percent)
}

impl Memory {
    pub fn new(pressure: PathBuf, info: PathBuf) -> Self {
        Self {
            pressure,
            info,
            trigger: None,
            failed: false,
        }
    }

    fn total(&self) -> io::Result<u64> {
        let text = fs::read_to_string(&self.pressure)?;
        // The first line, `some`, counts whenever at least one process waits.
        number(&text, "total=").ok_or_else(|| io::Error::other("no total"))
    }

    fn register(&self) -> io::Result<Trigger> {
        let total_us = self.total()?;
        let mut file = File::options()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&self.pressure)?;
        file.write_all(format!("some {STALL_US} {WINDOW_US}\0").as_bytes())?;
        Ok(Trigger { file, total_us })
    }

    /// Close the trigger on a thread of its own. This also removes it from `epoll`. Until then it can
    /// still wake up the loop, which ignores it. Without a thread, it closes here.
    fn remove(&mut self) {
        if let Some(trigger) = self.trigger.take() {
            let name = "frt-pressure-end".to_owned();
            let _ = thread::Builder::new()
                .name(name)
                .spawn(move || drop(trigger));
        }
    }

    /// Watch, or stop doing so. Returns the handle for `EPOLLPRI` if it is new.
    pub fn watch(&mut self, on: bool) -> Option<RawFd> {
        if !on {
            self.remove();
        } else if self.trigger.is_none() && !self.failed {
            match self.register() {
                Ok(trigger) => {
                    let trigger = self.trigger.insert(trigger);
                    return Some(trigger.file.as_raw_fd());
                }
                Err(e) => {
                    eprintln!("frt-broker: cannot watch the memory pressure: {e}");
                    self.failed = true;
                }
            }
        }
        None
    }

    /// The handle was ready. Whether memory is really needed.
    pub fn event(&mut self) -> bool {
        let Ok(total) = self.total() else {
            // The file is gone, and the handle would be ready for ever.
            self.remove();
            self.failed = true;
            return false;
        };
        let Some(trigger) = &mut self.trigger else {
            return false;
        };
        let waited = total.saturating_sub(trigger.total_us);
        trigger.total_us = total;
        waited >= STALL_US && self.is_low(LOW)
    }

    /// Whether memory is needed even without pressure so far.
    pub fn is_very_low(&self) -> bool {
        self.is_low(VERY_LOW)
    }

    fn is_low(&self, percent: u64) -> bool {
        fs::read_to_string(&self.info).is_ok_and(|info| is_below(&info, percent))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn numbers_come_from_the_right_line() {
        let info = "MemTotal:  1000 kB\nMemFree:  1 kB\nMemAvailable:  99 kB\n";
        assert!(is_below(info, 10) && !is_below(info, 9));
        assert!(!is_below("MemTotal: 1000 kB\n", 10));
        let pressure = "some avg10=0.00 avg60=0.00 avg300=0.00 total=12\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=3\n";
        assert_eq!(number(pressure, "total="), Some(12));
    }

    /// With the file of the kernel, because only that one blocks.
    #[test]
    fn nobody_waits_until_a_trigger_is_removed() {
        let mut memory = Memory::new("/proc/pressure/memory".into(), "/proc/meminfo".into());
        if !memory.pressure.exists() {
            return;
        }
        let mut times: Vec<_> = (0..21)
            .map(|_| {
                assert!(memory.watch(true).is_some());
                thread::sleep(Duration::from_millis(10));
                let start = Instant::now();
                memory.watch(false);
                start.elapsed()
            })
            .collect();
        times.sort_unstable();
        assert!(times[10] < Duration::from_millis(1), "{times:?}");
    }

    #[test]
    fn an_event_counts_only_after_a_long_wait_and_with_little_memory() {
        let dir = std::env::temp_dir().join(format!("frt-pressure-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let (pressure, info) = (dir.join("pressure"), dir.join("info"));
        let total = |us: u64| fs::write(&pressure, format!("some total={us}\n")).unwrap();
        let left = |percent: u64| {
            let text = format!("MemTotal: 100 kB\nMemAvailable: {percent} kB\n");
            fs::write(&info, text).unwrap();
        };
        let mut memory = Memory::new(pressure.clone(), info.clone());
        let old = 5_000_000;
        total(old);
        left(9);
        assert!(!memory.event());
        assert!(memory.watch(true).is_some() && memory.watch(true).is_none());
        // A new trigger can fire although nobody has waited since.
        total(old);
        assert!(!memory.event());
        total(old + STALL_US - 1);
        assert!(!memory.event());
        total(old + 2 * STALL_US - 1);
        assert!(memory.event() && !memory.event());
        left(10);
        total(old + 3 * STALL_US);
        assert!(!memory.event());
        left(5);
        assert!(!memory.is_very_low());
        left(4);
        assert!(memory.is_very_low());
        memory.watch(false);
        assert!(!memory.event());
        assert!(memory.watch(true).is_some());
        fs::remove_dir_all(dir).unwrap();
        assert!(!memory.event() && memory.trigger.is_none());
        assert!(memory.watch(true).is_none());
    }
}
