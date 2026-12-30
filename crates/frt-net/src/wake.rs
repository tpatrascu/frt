//! Notices that the computer has slept.
//!
//! The clock of tokio stands still meanwhile, so nothing that waits for a time can notice it.
//! `netwatch` tries that and does not see it on Linux. The kernel can end a timer when somebody
//! sets the clock, which it also does after each sleep. So this wakes up nobody otherwise.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::Duration;

use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

/// Shorter ones make no difference. The two clocks are not read at the same moment either.
const SHORTEST: Duration = Duration::from_millis(500);

#[derive(Debug)]
pub(crate) struct Wake {
    timer: AsyncFd<OwnedFd>,
    slept: Duration,
}

impl Wake {
    /// Must be called within a tokio runtime.
    pub(crate) fn new() -> io::Result<Self> {
        let flags = libc::TFD_NONBLOCK | libc::TFD_CLOEXEC;
        // SAFETY: no pointers. The result is checked before it is used.
        let fd = unsafe { libc::timerfd_create(libc::CLOCK_REALTIME, flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the kernel has just opened it, and nobody else has it.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        arm(&fd)?;
        // SAFETY: the timer stays open as long as it is registered, because `AsyncFd` owns it and
        // nobody here takes it out.
        let timer = unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) }?;
        Ok(Self {
            timer,
            slept: all_sleep()?,
        })
    }

    /// Waits for the next sleep, and says how long it was. Can be cancelled.
    pub(crate) async fn next(&mut self) -> io::Result<Duration> {
        loop {
            let mut ready = self.timer.readable().await?;
            let mut count = [0_u8; 8];
            // SAFETY: the buffer has the eight bytes that a timer writes.
            let read = unsafe {
                libc::read(
                    self.timer.get_ref().as_raw_fd(),
                    count.as_mut_ptr().cast(),
                    count.len(),
                )
            };
            let error = (read < 0).then(io::Error::last_os_error);
            match error.as_ref().map(io::Error::raw_os_error) {
                Some(Some(libc::EAGAIN)) => {
                    ready.clear_ready();
                    continue;
                }
                // Somebody has set the clock, or the computer has slept.
                None | Some(Some(libc::ECANCELED)) => {}
                Some(_) => return Err(error.expect("just seen")),
            }
            ready.clear_ready();
            arm(self.timer.get_ref())?;
            if let Some(slept) = self.note(all_sleep()?) {
                return Ok(slept);
            }
        }
    }

    /// How much was slept since the last time, if it matters.
    fn note(&mut self, all: Duration) -> Option<Duration> {
        let new = all.saturating_sub(self.slept);
        self.slept = all;
        (new >= SHORTEST).then_some(new)
    }
}

/// Lets the timer end when the clock is set. Its own time never comes.
fn arm(timer: &OwnedFd) -> io::Result<()> {
    const YEARS_100: libc::time_t = 100 * 365 * 24 * 60 * 60;
    let mut time = read_clock(libc::CLOCK_REALTIME)?;
    time.tv_sec += YEARS_100;
    let value = libc::itimerspec {
        it_interval: libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        },
        it_value: time,
    };
    let flags = libc::TFD_TIMER_ABSTIME | libc::TFD_TIMER_CANCEL_ON_SET;
    // SAFETY: `value` lives until the call returns, and nothing is written back.
    let result = unsafe {
        libc::timerfd_settime(
            timer.as_raw_fd(),
            flags,
            &raw const value,
            std::ptr::null_mut(),
        )
    };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn read_clock(clock: libc::clockid_t) -> io::Result<libc::timespec> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the kernel writes one `timespec`.
    if unsafe { libc::clock_gettime(clock, &raw mut time) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(time)
}

/// How long the computer has slept since it was started. Only one of the two clocks goes on.
fn all_sleep() -> io::Result<Duration> {
    let since_start = |clock| {
        let time = read_clock(clock)?;
        let seconds = u64::try_from(time.tv_sec).unwrap_or_default();
        let nanos = u32::try_from(time.tv_nsec).unwrap_or_default();
        io::Result::Ok(Duration::new(seconds, nanos))
    };
    let awake = since_start(libc::CLOCK_MONOTONIC)?;
    Ok(since_start(libc::CLOCK_BOOTTIME)?.saturating_sub(awake))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn nothing_happens_while_the_computer_is_awake() {
        let mut wake = Wake::new().unwrap();
        let next = tokio::time::timeout(Duration::from_millis(300), wake.next());
        assert!(next.await.is_err());
    }

    /// Setting the clock ends the timer in the same way as sleep. It must be armed again then.
    #[tokio::test]
    async fn setting_the_clock_is_not_sleep() {
        let mut wake = Wake::new().unwrap();
        for _ in 0..2 {
            // As if somebody had set the clock: it ends now, and says nothing about sleep.
            let zero = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            let soon = libc::itimerspec {
                it_interval: zero,
                it_value: libc::timespec { tv_sec: 1, ..zero },
            };
            let (fd, flags) = (wake.timer.get_ref().as_raw_fd(), libc::TFD_TIMER_ABSTIME);
            // SAFETY: as in `arm`.
            let result =
                unsafe { libc::timerfd_settime(fd, flags, &raw const soon, std::ptr::null_mut()) };
            assert_eq!(result, 0);
            let next = tokio::time::timeout(Duration::from_millis(100), wake.next());
            assert!(next.await.is_err());
        }
    }

    #[tokio::test]
    async fn each_sleep_counts_once() {
        let mut wake = Wake::new().unwrap();
        let second = Duration::from_secs(1);
        let before = wake.slept;
        assert_eq!(wake.note(before + 60 * second), Some(60 * second));
        assert_eq!(wake.note(before + 60 * second), None);
        assert_eq!(wake.note(before + 90 * second), Some(30 * second));
        assert_eq!(wake.note(before + 90 * second + SHORTEST / 2), None);
    }
}
