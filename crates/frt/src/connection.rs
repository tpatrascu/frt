//! The connection to the broker, which starts each app with a socket.

use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;
use std::time::Duration;

use frt_app::{Channels, Connector, NoStore};
use frt_ipc::{AppChannel, CallError, Error, Socket};

use proto::BrokerRequestDatabaseReply as Reply;
use proto::broker::{Client, Event};

/// From `crates/frt-broker/interfaces/broker.frt`.
#[allow(clippy::all, dead_code, unreachable_pub)]
mod proto {
    include!(concat!(env!("OUT_DIR"), "/ipc_broker.rs"));
}

/// Where the broker puts it.
const BROKER: RawFd = 3;
/// The version of its interface.
const VERSION: u16 = 1;

const NOT_STARTED: &str = "This app runs inside of FRT, which starts it in a sandbox. `frt build` \
                           makes a package that can be installed.";

pub struct Broker {
    pub channels: Arc<Channels>,
    channel: AppChannel,
}

impl Broker {
    /// Call this once, at the start.
    /// `wake` runs whenever something has come, on another thread.
    pub fn connect(wake: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        if !is_socket(BROKER) {
            return Err(NOT_STARTED.into());
        }
        // SAFETY: it is open, and nothing else in this process knows about it, since this is called
        // once at the start.
        let broker = unsafe { OwnedFd::from_raw_fd(BROKER) };
        let broker = Socket::from_owned_fd(broker, false).map_err(|_| NOT_STARTED)?;
        let channels = Channels::start(wake)
            .map_err(|err| format!("the app cannot start its threads: {err}"))?;
        let channel = channels.add(broker, VERSION);
        if channel.wait_handshake() != Ok(VERSION) {
            return Err("this version of FRT cannot run the app".into());
        }
        Ok(Self {
            channels: Arc::new(channels),
            channel,
        })
    }

    /// Ask for a database under its name in `frt.toml`.
    pub fn database(&self, name: &'static str) -> impl Connector + use<> {
        Request {
            name,
            channel: self.channel.clone(),
        }
    }

    /// What the broker has said since the last call, without waiting.
    pub fn next(&self) -> Option<Said> {
        while let Some(event) = self.channel.try_recv_event() {
            // If a right is gone, its channels close, and the library notices that. A hidden app has
            // nothing to save before it is frozen, because the elements stay as they are.
            match Event::decode(VERSION, event.event_id, &event.payload, event.handles) {
                Ok(Event::Stop { deadline_ms, .. }) => {
                    return Some(Said::Stop(Duration::from_millis(deadline_ms.into())));
                }
                #[cfg(feature = "ui")]
                Ok(Event::Pane {
                    pane,
                    kind,
                    space,
                    me,
                    channel,
                }) => {
                    if let Ok(socket) = Socket::from_channel_fd(channel, false) {
                        return Some(Said::Pane(Wanted {
                            pane,
                            kind,
                            space,
                            me,
                            channel: self.channels.add(socket, frt_ui::PANE_VERSION),
                        }));
                    }
                }
                _ => {}
            }
        }
        // The broker has ended, and every store with it.
        self.channel
            .is_closed()
            .then_some(Said::Stop(Duration::ZERO))
    }
}

/// What the app has to do.
pub enum Said {
    /// End. This much time is left to save.
    Stop(Duration),
    #[cfg(feature = "ui")]
    Pane(Wanted),
}

/// A pane that the user has opened, or one that needs a new channel.
#[cfg(feature = "ui")]
pub struct Wanted {
    pub pane: u64,
    /// Empty for the first one of the app.
    pub kind: String,
    pub space: Option<u64>,
    pub me: u64,
    pub channel: AppChannel,
}

struct Request {
    name: &'static str,
    channel: AppChannel,
}

impl Connector for Request {
    fn connect(&self) -> Result<[Socket; 2], NoStore> {
        let reply = Client::new(self.channel.clone()).request_database(self.name.into());
        match reply {
            Ok(Reply::Granted { channel, live }) => {
                let socket = |channel| Socket::from_channel_fd(channel, false);
                match (socket(channel), socket(live)) {
                    (Ok(database), Ok(live)) => Ok([database, live]),
                    _ => Err(NoStore::NotNow),
                }
            }
            Ok(Reply::Denied) => Err(NoStore::Denied),
            Ok(Reply::Unavailable) => Err(NoStore::NotNow),
            Err(CallError::Service(Error::Closed)) => Err(NoStore::Over),
            Err(_) => Err(NoStore::NotNow),
        }
    }
}

fn is_socket(fd: RawFd) -> bool {
    // SAFETY: `fstat` only writes to the buffer, and says so if there is no such file.
    unsafe {
        let mut found: libc::stat = std::mem::zeroed();
        libc::fstat(fd, &mut found) == 0 && found.st_mode & libc::S_IFMT == libc::S_IFSOCK
    }
}
