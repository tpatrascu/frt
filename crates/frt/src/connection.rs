//! The connection to the broker, which starts each app with a socket.

use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::sync::mpsc::channel;

use frt_ipc::{AppLoop, ChannelMode, Socket};

/// Where the broker puts it.
const BROKER: RawFd = 3;
/// The version of its interface.
const VERSION: u16 = 1;

const NOT_STARTED: &str = "This app runs inside of FRT, which starts it in a sandbox. `frt build` \
                           makes a package that can be installed.";

/// Wait without using any time until the broker ends the connection.
pub fn until_closed() -> Result<(), String> {
    if !is_socket(BROKER) {
        return Err(NOT_STARTED.into());
    }
    // SAFETY: it is open, and nothing else in this process knows about it, since this is called once
    // at the start.
    let broker = unsafe { OwnedFd::from_raw_fd(BROKER) };
    let broker = Socket::from_owned_fd(broker, false).map_err(|_| NOT_STARTED)?;
    let (sender, closed) = channel();
    let threads = AppLoop::spawn(move || _ = sender.send(()))
        .map_err(|err| format!("the app cannot start its threads: {err}"))?;
    let broker = threads.add_channel(broker, VERSION, ChannelMode::AppToService);
    if broker.wait_handshake() != Ok(VERSION) {
        return Err("this version of FRT cannot run the app".into());
    }
    _ = closed.recv();
    broker.close();
    threads.shutdown();
    Ok(())
}

fn is_socket(fd: RawFd) -> bool {
    // SAFETY: `fstat` only writes to the buffer, and says so if there is no such file.
    unsafe {
        let mut found: libc::stat = std::mem::zeroed();
        libc::fstat(fd, &mut found) == 0 && found.st_mode & libc::S_IFMT == libc::S_IFSOCK
    }
}
