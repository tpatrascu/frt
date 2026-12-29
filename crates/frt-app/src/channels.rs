//! The thread that waits for messages, for all channels of an app.

use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use frt_ipc::{AppChannel, AppLoop, ChannelMode, Socket};

/// Also if a thread has panicked while it had the lock. All states here are complete at any time.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One thread for all channels: that of the broker, and two for each database. It sleeps while
/// nothing comes.
pub struct Channels {
    threads: AppLoop,
    signal: Arc<Signal>,
}

/// Counts whenever something has come.
struct Signal {
    count: Mutex<u64>,
    counted: Condvar,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Signal {
    fn notify(&self) {
        *lock(&self.count) += 1;
        self.counted.notify_all();
        (self.wake)();
    }
}

impl Channels {
    /// `wake` runs whenever there may be something new, such as changed rows, a store that is there
    /// again, or the end of a channel. It must return at once. A user interface plans a frame there.
    pub fn start(wake: impl Fn() + Send + Sync + 'static) -> io::Result<Self> {
        let signal = Arc::new(Signal {
            count: Mutex::new(0),
            counted: Condvar::new(),
            wake: Box::new(wake),
        });
        let on_wake = Arc::clone(&signal);
        Ok(Self {
            threads: AppLoop::spawn(move || on_wake.notify())?,
            signal,
        })
    }

    /// The app's end of a channel. `version` is the newest one of its interface that the app knows.
    pub fn add(&self, socket: Socket, version: u16) -> AppChannel {
        (self.threads).add_channel(socket, version, ChannelMode::AppToService)
    }

    /// How often something has come. Whoever looks at the count first and then for news can
    /// [wait](Channels::wait) without missing any.
    pub fn count(&self) -> u64 {
        *lock(&self.signal.count)
    }

    /// Wait until something has come since this count, but at most for this time.
    pub fn wait(&self, seen: u64, time: Duration) {
        let count = lock(&self.signal.count);
        let same = |count: &mut u64| *count == seen;
        let waited = (self.signal.counted).wait_timeout_while(count, time, same);
        drop(waited.unwrap_or_else(PoisonError::into_inner));
    }

    pub(crate) fn notify(&self) {
        self.signal.notify();
    }
}
