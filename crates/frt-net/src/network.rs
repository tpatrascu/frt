//! Notices that the networks of this computer have changed.
//!
//! `netwatch` can do that too, but its monitor also looks at the clock every 15 s to notice sleep, or
//! every hour in our copy for iroh.
//! Each such timer wakes up the computer several times, and [`crate::wake`] notices sleep without one.
//! Here, only the kernel wakes somebody up.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::Duration;

use netwatch::interfaces::State;
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::sync::mpsc::{self, error::TrySendError};
use tokio::task::JoinSet;
use tokio::time::sleep;

/// Changes come in groups, so wait until most of them are over.
const SETTLE: Duration = Duration::from_millis(250);

/// Addresses, routes and rules, of both kinds. Not the interfaces, because each search for wireless
/// networks is a message about one.
const GROUPS: i32 = libc::RTMGRP_IPV4_IFADDR
    | libc::RTMGRP_IPV4_ROUTE
    | libc::RTMGRP_IPV6_IFADDR
    | libc::RTMGRP_IPV6_ROUTE
    | group(libc::RTNLGRP_IPV4_RULE)
    | group(libc::RTNLGRP_IPV6_RULE);

const fn group(number: libc::c_uint) -> i32 {
    1 << (number - 1)
}

/// Ends with this value.
#[derive(Debug)]
pub(crate) struct Changes {
    changes: mpsc::Receiver<()>,
    _task: JoinSet<()>,
}

impl Changes {
    /// Must be called within a tokio runtime.
    pub(crate) async fn new() -> io::Result<Self> {
        let socket = open()?;
        // SAFETY: the socket stays open as long as it is registered, because `AsyncFd` owns it and
        // nobody here takes it out.
        let socket = unsafe { AsyncFd::register_with_interest(socket, Interest::READABLE) }?;
        // After the socket was opened, so nothing is missed in between.
        let state = State::new().await;
        // One is enough: whoever hears of a change looks at everything.
        let (sender, changes) = mpsc::channel(1);
        let mut task = JoinSet::new();
        task.spawn(watch(socket, state, sender));
        Ok(Self {
            changes,
            _task: task,
        })
    }

    /// Waits until the networks are different from the last time. `None` if that cannot be noticed
    /// anymore. Can be cancelled.
    pub(crate) async fn next(&mut self) -> Option<()> {
        self.changes.recv().await
    }
}

fn open() -> io::Result<OwnedFd> {
    let kind = libc::SOCK_RAW | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC;
    // SAFETY: no pointers. The result is checked before it is used.
    let fd = unsafe { libc::socket(libc::AF_NETLINK, kind, libc::NETLINK_ROUTE) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel has just opened it, and nobody else has it.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: all zeros are a valid address.
    let mut address: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    address.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    address.nl_groups = GROUPS.cast_unsigned();
    // SAFETY: the address is as long as is said, and only read.
    let bound = unsafe {
        libc::bind(
            fd.as_raw_fd(),
            (&raw const address).cast(),
            size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if bound < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

async fn watch(socket: AsyncFd<OwnedFd>, mut last: State, changes: mpsc::Sender<()>) {
    loop {
        let Ok(mut ready) = socket.readable().await else {
            return;
        };
        let said = read_all(socket.get_ref());
        ready.clear_ready();
        match said {
            Ok(true) => {}
            Ok(false) => continue,
            Err(_) => return,
        }
        sleep(SETTLE).await;
        // What is said from here on is another change.
        if read_all(socket.get_ref()).is_err() {
            return;
        }
        let state = State::new().await;
        if state != last {
            last = state;
            if let Err(TrySendError::Closed(())) = changes.try_send(()) {
                return;
            }
        }
    }
}

/// Throws away everything that the kernel has said, and returns whether that was something.
fn read_all(socket: &OwnedFd) -> io::Result<bool> {
    let mut said = false;
    let mut buffer = [0_u8; 1024];
    loop {
        // SAFETY: the buffer is as long as is said. The rest of a longer message is dropped.
        let read = unsafe {
            libc::recv(
                socket.as_raw_fd(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                0,
            )
        };
        if read >= 0 {
            said = true;
            continue;
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::EAGAIN) => return Ok(said),
            Some(libc::EINTR) => {}
            // There was more than fits. So something has changed.
            Some(libc::ENOBUFS) => said = true,
            _ => return Err(error),
        }
    }
}
