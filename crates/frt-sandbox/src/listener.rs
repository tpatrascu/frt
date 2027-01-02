//! `SECCOMP_RET_USER_NOTIF` listener FD handoff, notification draining, refused-syscall accounting,
//! and per-app flood protection.

use std::collections::BTreeMap;
use std::io;
use std::mem::{MaybeUninit, size_of};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::ptr;
use std::time::{Duration, Instant};

use crate::bpf::{SECCOMP_GET_NOTIF_SIZES, SeccompData};
use crate::profiles::MAX_TESTED_SYSCALL_NR;

/// `_IOWR('!', 0, struct seccomp_notif)` on x86_64 Linux (`sizeof(seccomp_notif) == 80`).
pub const SECCOMP_IOCTL_NOTIF_RECV: libc::c_ulong = 0xc050_2100;
/// `_IOWR('!', 1, struct seccomp_notif_resp)` on x86_64 Linux (`sizeof(seccomp_notif_resp) == 24`).
pub const SECCOMP_IOCTL_NOTIF_SEND: libc::c_ulong = 0xc018_2101;

/// Default number of distinct refused syscall numbers before warning the user.
pub const DEFAULT_DISTINCT_WARN_THRESHOLD: usize = 8;
/// Default per-app refused-syscall flood threshold (notifications per 1-second window).
pub const DEFAULT_MAX_REFUSED_PER_SEC: u32 = 1_000;

/// Mirror of `struct seccomp_notif_sizes` from `<linux/seccomp.h>`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SeccompNotifSizes {
    pub seccomp_notif: u16,
    pub seccomp_notif_resp: u16,
    pub seccomp_data: u16,
}

/// Mirror of `struct seccomp_notif` from `<linux/seccomp.h>`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SeccompNotif {
    pub id: u64,
    pub pid: u32,
    pub flags: u32,
    pub data: SeccompData,
}

/// Mirror of `struct seccomp_notif_resp` from `<linux/seccomp.h>`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SeccompNotifResp {
    pub id: u64,
    pub val: i64,
    pub error: i32,
    pub flags: u32,
}

/// Query kernel struct sizes for seccomp user notifications (`SECCOMP_GET_NOTIF_SIZES`).
pub fn query_notif_sizes() -> io::Result<SeccompNotifSizes> {
    let mut sizes = SeccompNotifSizes::default();
    let rc = unsafe {
        libc::syscall(
            libc::SYS_seccomp,
            SECCOMP_GET_NOTIF_SIZES,
            0 as libc::c_ulong,
            &mut sizes as *mut SeccompNotifSizes,
        )
    };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(sizes)
    }
}

/// Owned `SECCOMP_RET_USER_NOTIF` listener file descriptor held by the broker (or test harness).
#[derive(Debug)]
pub struct SeccompListener {
    fd: OwnedFd,
}

impl SeccompListener {
    /// Wrap a received seccomp listener FD.
    #[must_use]
    pub fn from_owned_fd(fd: OwnedFd) -> Self {
        Self { fd }
    }

    /// Borrow the underlying raw FD (e.g. for `epoll_ctl`).
    #[must_use]
    pub fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    /// Read one pending notification directly via `SECCOMP_IOCTL_NOTIF_RECV` when the caller
    /// already observed `EPOLLIN`/`POLLIN`.
    fn recv_ready(&self) -> io::Result<Option<SeccompNotif>> {
        // The kernel mandates that `seccomp_notif` is zero-initialized before `RECV`.
        let mut notif: SeccompNotif = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::ioctl(
                self.fd.as_raw_fd(),
                SECCOMP_IOCTL_NOTIF_RECV,
                &mut notif as *mut SeccompNotif,
            )
        };
        if rc < 0 {
            let err = io::Error::last_os_error();
            match err.raw_os_error() {
                Some(libc::ENOENT | libc::EINTR | libc::EAGAIN) => Ok(None),
                _ => Err(err),
            }
        } else {
            Ok(Some(notif))
        }
    }

    /// Non-blocking poll check followed by `SECCOMP_IOCTL_NOTIF_RECV`.
    ///
    /// Returns:
    /// - `Ok(Some(notif))` when a refused-syscall notification was read.
    /// - `Ok(None)` when no notification is currently pending (or the target thread vanished with
    ///   `ENOENT` before `RECV` completed).
    pub fn try_recv(&self) -> io::Result<Option<SeccompNotif>> {
        let mut pfd = libc::pollfd {
            fd: self.fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let prc = unsafe { libc::poll(&mut pfd, 1, 0) };
        if prc < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                return Ok(None);
            }
            return Err(err);
        }
        if prc == 0 || (pfd.revents & libc::POLLIN) == 0 {
            return Ok(None);
        }
        self.recv_ready()
    }

    /// Reply `-EPERM` to notification `id`.
    ///
    /// Never sets `SECCOMP_USER_NOTIF_FLAG_CONTINUE`. Returns `Ok(false)` if the target task
    /// exited before the response could be delivered (`ENOENT`).
    pub fn reply_eperm(&self, id: u64) -> io::Result<bool> {
        let resp = SeccompNotifResp {
            id,
            val: 0,
            error: -libc::EPERM,
            flags: 0,
        };
        let rc = unsafe {
            libc::ioctl(
                self.fd.as_raw_fd(),
                SECCOMP_IOCTL_NOTIF_SEND,
                &resp as *const SeccompNotifResp,
            )
        };
        if rc < 0 {
            let err = io::Error::last_os_error();
            match err.raw_os_error() {
                Some(libc::ENOENT) => Ok(false),
                _ => Err(err),
            }
        } else {
            Ok(true)
        }
    }

    /// Drain up to `max_batch` pending notifications, replying `-EPERM` to each and updating
    /// `tracker`. Bounding each drain pass ensures a flooding process cannot starve other channels
    /// sharing the broker's single `epoll` thread.
    pub fn drain_and_deny(
        &self,
        tracker: &mut SyscallTracker,
        now: Instant,
        max_batch: usize,
    ) -> io::Result<DrainOutcome> {
        let mut outcome = DrainOutcome::default();
        for i in 0..max_batch {
            let next = if i == 0 {
                self.recv_ready()?
            } else {
                self.try_recv()?
            };
            let Some(notif) = next else {
                break;
            };
            let nr = notif.data.nr as u32;
            let action = tracker.record(nr, now);
            outcome.handled += 1;
            match action {
                SyscallAction::Counted => {}
                SyscallAction::WarnDistinct => outcome.warn_distinct = true,
                SyscallAction::FloodLimitExceeded => {
                    outcome.flood_exceeded = true;
                    // Reply EPERM so the task doesn't hang if not killed immediately, then stop
                    // draining this flooder right away.
                    let _ = self.reply_eperm(notif.id);
                    break;
                }
            }
            let _ = self.reply_eperm(notif.id)?;
        }
        Ok(outcome)
    }
}

/// Summary returned by [`SeccompListener::drain_and_deny`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DrainOutcome {
    pub handled: usize,
    pub warn_distinct: bool,
    pub flood_exceeded: bool,
}

/// Decision returned by [`SyscallTracker::record`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyscallAction {
    Counted,
    WarnDistinct,
    FloodLimitExceeded,
}

/// Under this number, [`SyscallTracker`] counts all calls above [`MAX_TESTED_SYSCALL_NR`] together.
pub const UNKNOWN_SYSCALL_NR: u32 = u32::MAX;

/// Per-process refused-syscall counter and 1-second rate-limit flood guard.
#[derive(Debug, Clone)]
pub struct SyscallTracker {
    total: u64,
    counts: BTreeMap<u32, u64>,
    distinct_warn_threshold: usize,
    warned_distinct: bool,
    max_per_second: Option<u32>,
    window_start: Option<Instant>,
    window_count: u32,
}

impl SyscallTracker {
    /// Create a tracker with the default warning threshold (8 distinct calls) and flood limit
    /// (1,000 refused calls/second).
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits(
            DEFAULT_DISTINCT_WARN_THRESHOLD,
            Some(DEFAULT_MAX_REFUSED_PER_SEC),
        )
    }

    /// Create a tracker with custom warning threshold and optional per-second flood limit
    /// (`None` disables flood termination, e.g. for `frt-escape --full`).
    #[must_use]
    pub fn with_limits(distinct_warn_threshold: usize, max_per_second: Option<u32>) -> Self {
        Self {
            total: 0,
            counts: BTreeMap::new(),
            distinct_warn_threshold,
            warned_distinct: false,
            max_per_second,
            window_start: None,
            window_count: 0,
        }
    }

    /// Record one refused syscall number `nr` at timestamp `now`.
    pub fn record(&mut self, nr: u32, now: Instant) -> SyscallAction {
        self.total = self.total.saturating_add(1);
        // The app chooses the number, and there are a billion that do not exist. Each one of its
        // own would fill the memory of the broker.
        let nr = if nr > MAX_TESTED_SYSCALL_NR {
            UNKNOWN_SYSCALL_NR
        } else {
            nr
        };
        *self.counts.entry(nr).or_insert(0) += 1;

        if let Some(limit) = self.max_per_second {
            match self.window_start {
                Some(start) if now.saturating_duration_since(start) < Duration::from_secs(1) => {
                    self.window_count = self.window_count.saturating_add(1);
                }
                _ => {
                    self.window_start = Some(now);
                    self.window_count = 1;
                }
            }
            if self.window_count > limit {
                return SyscallAction::FloodLimitExceeded;
            }
        }

        if !self.warned_distinct && self.counts.len() > self.distinct_warn_threshold {
            self.warned_distinct = true;
            return SyscallAction::WarnDistinct;
        }
        SyscallAction::Counted
    }

    #[must_use]
    pub fn total(&self) -> u64 {
        self.total
    }

    #[must_use]
    pub fn distinct_count(&self) -> usize {
        self.counts.len()
    }

    #[must_use]
    pub fn counts(&self) -> &BTreeMap<u32, u64> {
        &self.counts
    }

    #[must_use]
    pub fn warned_distinct(&self) -> bool {
        self.warned_distinct
    }
}

impl Default for SyscallTracker {
    fn default() -> Self {
        Self::new()
    }
}

/// Zero-allocation launcher-side handoff: send `lfd` over `boot_fd` with `SCM_RIGHTS` and wait for
/// the broker's 1-byte ack (`b'A'`).
///
/// Called by `frt-launch` while Filter 1 is active and before Filter 2 blocks `sendmsg`. Uses only
/// `sendmsg` and `read` (both permitted in Filter 1 bootstrap mode) and makes zero heap
/// allocations.
pub fn send_listener_fd(boot_fd: RawFd, lfd: RawFd) -> io::Result<()> {
    let mut marker = [b'L'; 1];
    let mut iov = libc::iovec {
        iov_base: marker.as_mut_ptr().cast(),
        iov_len: marker.len(),
    };

    let cmsg_space = unsafe { libc::CMSG_SPACE(size_of::<RawFd>() as u32) } as usize;
    assert!(cmsg_space <= 64, "unexpected CMSG_SPACE size");
    #[repr(C, align(8))]
    struct CmsgBuf([u8; 64]);
    let mut cmsg_buf = CmsgBuf([0u8; 64]);

    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_buf.0.as_mut_ptr().cast();
    msg.msg_controllen = cmsg_space;

    unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        if cmsg.is_null() {
            return Err(io::Error::other("CMSG_FIRSTHDR returned null"));
        }
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(size_of::<RawFd>() as u32) as usize;
        ptr::copy_nonoverlapping(&lfd, libc::CMSG_DATA(cmsg).cast::<RawFd>(), 1);
    }

    loop {
        let rc = unsafe { libc::sendmsg(boot_fd, &msg, libc::MSG_NOSIGNAL) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(err);
        }
        if rc != 1 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "short sendmsg during listener handoff",
            ));
        }
        break;
    }

    // Wait for the broker's 1-byte ack so we know it has registered the listener FD.
    let mut ack = [0u8; 1];
    loop {
        let rc = unsafe { libc::read(boot_fd, ack.as_mut_ptr().cast(), 1) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(err);
        }
        if rc == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "broker closed bootstrap socket before acking listener FD",
            ));
        }
        if ack[0] != b'A' {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid bootstrap ack byte",
            ));
        }
        return Ok(());
    }
}

/// Broker/harness-side handoff: wait up to `timeout` for `frt-launch` to send the seccomp listener
/// FD over `boot_fd`, extract it with `MSG_CMSG_CLOEXEC`, and send back the 1-byte ack `b'A'`.
pub fn recv_listener_fd(boot_fd: RawFd, timeout: Duration) -> io::Result<SeccompListener> {
    let deadline = Instant::now() + timeout;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out waiting for frt-launch seccomp listener FD",
            ));
        }
        let rem_ms = deadline
            .saturating_duration_since(now)
            .as_millis()
            .min(i32::MAX as u128) as i32;
        let mut pfd = libc::pollfd {
            fd: boot_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let prc = unsafe { libc::poll(&mut pfd, 1, rem_ms) };
        if prc < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(err);
        }
        if prc == 0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out waiting for frt-launch seccomp listener FD",
            ));
        }
        break;
    }

    let mut marker = [0u8; 4];
    let mut iov = libc::iovec {
        iov_base: marker.as_mut_ptr().cast(),
        iov_len: marker.len(),
    };
    #[repr(C, align(8))]
    struct CmsgBuf([u8; 64]);
    let mut cmsg_buf = CmsgBuf([0u8; 64]);

    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_buf.0.as_mut_ptr().cast();
    msg.msg_controllen = cmsg_buf.0.len();

    let n = loop {
        let rc = unsafe { libc::recvmsg(boot_fd, &mut msg, libc::MSG_CMSG_CLOEXEC) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(err);
        }
        break rc;
    };

    // Always harvest any received FDs first so none can leak on error.
    let mut received: Vec<OwnedFd> = Vec::new();
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let header_len = libc::CMSG_LEN(0) as usize;
                let data_len = ((*cmsg).cmsg_len).saturating_sub(header_len);
                let count = data_len / size_of::<RawFd>();
                let data_ptr = libc::CMSG_DATA(cmsg);
                for i in 0..count {
                    let mut raw = MaybeUninit::<RawFd>::uninit();
                    ptr::copy_nonoverlapping(
                        data_ptr.add(i * size_of::<RawFd>()),
                        raw.as_mut_ptr().cast::<u8>(),
                        size_of::<RawFd>(),
                    );
                    received.push(OwnedFd::from_raw_fd(raw.assume_init()));
                }
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
    }

    if n == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "frt-launch closed bootstrap socket without sending listener FD",
        ));
    }
    if (msg.msg_flags & (libc::MSG_CTRUNC | libc::MSG_TRUNC)) != 0
        || n != 1
        || marker[0] != b'L'
        || received.len() != 1
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "malformed listener handoff message from frt-launch",
        ));
    }

    let listener = SeccompListener::from_owned_fd(received.pop().unwrap());

    // Ack so frt-launch closes boot_fd, installs Filter 2, and calls execve.
    let ack = [b'A'; 1];
    loop {
        let rc = unsafe { libc::send(boot_fd, ack.as_ptr().cast(), 1, libc::MSG_NOSIGNAL) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(err);
        }
        break;
    }

    Ok(listener)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_notif_struct_sizes_match_rust_definitions() {
        let sizes = query_notif_sizes().expect("SECCOMP_GET_NOTIF_SIZES must succeed");
        assert_eq!(usize::from(sizes.seccomp_notif), size_of::<SeccompNotif>());
        assert_eq!(
            usize::from(sizes.seccomp_notif_resp),
            size_of::<SeccompNotifResp>()
        );
        assert_eq!(usize::from(sizes.seccomp_data), size_of::<SeccompData>());
    }

    #[test]
    fn tracker_counts_warns_and_trips_flood_guard() {
        let mut t = SyscallTracker::with_limits(2, Some(5));
        let t0 = Instant::now();

        assert_eq!(t.record(41, t0), SyscallAction::Counted);
        assert_eq!(t.record(41, t0), SyscallAction::Counted);
        assert_eq!(t.record(42, t0), SyscallAction::Counted);
        // 3rd distinct syscall exceeds threshold 2 -> warn once.
        assert_eq!(t.record(43, t0), SyscallAction::WarnDistinct);
        assert!(t.warned_distinct());
        assert_eq!(t.record(44, t0), SyscallAction::Counted);
        // 6th call inside 1s exceeds limit 5 -> flood!
        assert_eq!(t.record(41, t0), SyscallAction::FloodLimitExceeded);

        // Next second resets window.
        let t1 = t0 + Duration::from_millis(1050);
        assert_eq!(t.record(41, t1), SyscallAction::Counted);
        assert_eq!(t.total(), 7);
        assert_eq!(t.distinct_count(), 4);
    }

    #[test]
    fn invented_numbers_take_no_memory() {
        let mut t = SyscallTracker::new();
        let t0 = Instant::now();
        // 900 per second, which is below the limit for floods.
        for i in 0..1_000_000_u32 {
            let now = t0 + Duration::from_micros(u64::from(i) * 1_111);
            assert_ne!(t.record(i, now), SyscallAction::FloodLimitExceeded);
        }
        assert_eq!(t.total(), 1_000_000);
        assert_eq!(t.distinct_count(), MAX_TESTED_SYSCALL_NR as usize + 2);
        assert_eq!(
            t.counts()[&UNKNOWN_SYSCALL_NR],
            999_999 - u64::from(MAX_TESTED_SYSCALL_NR)
        );
    }
}
