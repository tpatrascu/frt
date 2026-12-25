//! Deadlines, watched by one thread.

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Instant;

type Action = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Due {
    next: u64,
    actions: BTreeMap<(Instant, u64), Action>,
    /// When the thread looks again without being woken. `None` if it sleeps for ever.
    looks_at: Option<Instant>,
    closing: bool,
    #[cfg(test)]
    looks: u64,
}

#[derive(Default)]
struct Shared {
    due: Mutex<Due>,
    changed: Condvar,
}

impl Shared {
    fn due(&self) -> MutexGuard<'_, Due> {
        self.due.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn watch(&self) {
        let mut due = self.due();
        while !due.closing {
            #[cfg(test)]
            {
                due.looks += 1;
            }
            let now = Instant::now();
            let first = due.actions.keys().next().map(|(at, _)| *at);
            if first.is_some_and(|at| at <= now) {
                let action = due.actions.pop_first();
                drop(due);
                // Without the lock, because it may start or end other deadlines.
                if let Some((_, action)) = action {
                    action();
                }
                due = self.due();
                continue;
            }
            due.looks_at = first;
            due = match first {
                None => (self.changed.wait(due)).unwrap_or_else(|err| err.into_inner()),
                Some(at) => {
                    let result = self.changed.wait_timeout(due, at - now);
                    result.unwrap_or_else(|err| err.into_inner()).0
                }
            };
        }
    }
}

/// Does something at a certain time, unless it is no longer needed then.
///
/// The thread sleeps until the next deadline. Without one, it does not wake up.
pub(crate) struct Deadlines {
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Deadlines {
    pub(crate) fn start() -> std::io::Result<Self> {
        let shared = Arc::new(Shared::default());
        let watched = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("frt-deadlines".into())
            .spawn(move || watched.watch())?;
        Ok(Self {
            shared,
            thread: Mutex::new(Some(thread)),
        })
    }

    /// Run the action at this time. It must be short, and must not wait for anything.
    pub(crate) fn at(&self, at: Instant, action: impl FnOnce() + Send + 'static) -> Deadline {
        let mut due = self.shared.due();
        let key = (at, due.next);
        due.next += 1;
        due.actions.insert(key, Box::new(action));
        // Most calls end long before their deadline, so waking the thread each time would be a
        // waste. It also is not woken when a deadline is no longer needed.
        if due.looks_at.is_none_or(|looks_at| at < looks_at) {
            due.looks_at = Some(at);
            self.shared.changed.notify_one();
        }
        Deadline {
            shared: Arc::clone(&self.shared),
            key,
        }
    }

    /// End the thread. Nothing happens at the remaining deadlines.
    pub(crate) fn close(&self) {
        self.shared.due().closing = true;
        self.shared.changed.notify_one();
        let thread = self.thread.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(thread) = { thread }.take() {
            let _ = thread.join();
        }
        let actions = std::mem::take(&mut self.shared.due().actions);
        drop(actions);
    }

    #[cfg(test)]
    pub(crate) fn looks(&self) -> u64 {
        self.shared.due().looks
    }
}

/// Dropping it cancels the action, unless that has already begun.
#[must_use]
pub(crate) struct Deadline {
    shared: Arc<Shared>,
    key: (Instant, u64),
}

impl Drop for Deadline {
    fn drop(&mut self) {
        let action = self.shared.due().actions.remove(&self.key);
        drop(action);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use super::*;

    #[test]
    fn actions_run_in_order_unless_dropped() {
        let deadlines = Deadlines::start().unwrap();
        let (sender, receiver) = channel();
        let now = Instant::now();
        let mut kept = Vec::new();
        for ms in [60, 20, 40] {
            let sender = sender.clone();
            let at = now + Duration::from_millis(ms);
            kept.push(deadlines.at(at, move || sender.send((ms, Instant::now() >= at)).unwrap()));
        }
        drop(kept.remove(2));
        assert_eq!(receiver.recv(), Ok((20, true)));
        assert_eq!(receiver.recv(), Ok((60, true)));
        assert!(receiver.try_recv().is_err());
        deadlines.close();
    }

    #[test]
    fn the_thread_sleeps_without_deadlines() {
        let deadlines = Deadlines::start().unwrap();
        for _ in 0..1_000 {
            drop(deadlines.at(Instant::now() + Duration::from_millis(50), || ()));
        }
        // It looks once more for the last of them, and then no more.
        std::thread::sleep(Duration::from_millis(150));
        let looks = deadlines.looks();
        assert!(looks < 100, "{looks}");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(deadlines.looks(), looks);
        deadlines.close();
    }
}
