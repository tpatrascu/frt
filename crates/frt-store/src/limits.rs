//! Deadlines, watched by one thread, and how often something may happen.

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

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

/// How many changes an app can make.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    /// On average.
    pub per_second: u32,
    /// At once, if it has made none for a while.
    pub burst: u32,
}

/// Counts what is left of a [`Rate`].
#[derive(Debug, Default)]
pub(crate) struct Allowance {
    /// When everything is available again, seen from the last time.
    full_at: Option<Instant>,
}

impl Allowance {
    /// Whether one more is allowed now. If so, it counts.
    pub(crate) fn take(&mut self, rate: Rate, now: Instant) -> bool {
        let each = Duration::from_secs(1) / rate.per_second.max(1);
        let full_at = self.full_at.map_or(now, |at| at.max(now)) + each;
        let allowed = full_at - now <= each * rate.burst;
        if allowed {
            self.full_at = Some(full_at);
        }
        allowed
    }
}

/// If a view of the same live query is given up twice within this time, the query ends.
const GIVEN_UP_AGAIN: Duration = Duration::from_secs(60);
/// Then the app cannot open live queries for so long.
const PAUSE: Duration = Duration::from_secs(10);

/// The views of an app that fdb has given up, because they were too slow, too large or have failed.
///
/// Belongs to the app and not to its group, or the app could open another group to begin again.
#[derive(Debug, Default)]
pub(crate) struct GivenUp {
    /// When it happened last, for each registered live query.
    last: BTreeMap<usize, Instant>,
    pause_until: Option<Instant>,
}

impl GivenUp {
    /// These registered live queries have lost their view just now, which was opened at the given
    /// time. Returns for each whether it was opened again after it had been given up.
    ///
    /// A commit can end several of them, also with the same number. Those count as one.
    pub(crate) fn add(&mut self, views: &[(usize, Instant)], now: Instant) -> Vec<bool> {
        let again: Vec<_> = (views.iter())
            .map(|(number, opened)| {
                (self.last.get(number))
                    .is_some_and(|last| opened > last && now - *last < GIVEN_UP_AGAIN)
            })
            .collect();
        (self.last).extend(views.iter().map(|(number, _)| (*number, now)));
        if again.contains(&true) {
            self.pause_until = Some(now + PAUSE);
        }
        again
    }

    pub(crate) fn is_paused(&self, now: Instant) -> bool {
        self.pause_until.is_some_and(|until| now < until)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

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
    fn a_rate_allows_bursts_but_no_more_on_average() {
        let rate = Rate {
            per_second: 10,
            burst: 5,
        };
        let begin = Instant::now();
        let mut allowance = Allowance::default();
        let mut count = |ms: u64| {
            let now = begin + Duration::from_millis(ms);
            (0..100).filter(|_| allowance.take(rate, now)).count()
        };
        assert_eq!(count(0), 5);
        assert_eq!(count(99), 0);
        assert_eq!(count(100), 1);
        assert_eq!(count(350), 2);
        assert_eq!(count(400), 1);
        assert_eq!(count(60_000), 5);
    }

    #[test]
    fn a_view_comes_back_once_in_a_minute() {
        let begin = Instant::now();
        let at = |seconds: u64| begin + Duration::from_secs(seconds);
        let mut given_up = GivenUp::default();
        // Three at once. Two of them have the same number.
        let views = [(1, at(0)), (1, at(1)), (2, at(0))];
        assert_eq!(given_up.add(&views, at(5)), [false; 3]);
        assert!(!given_up.is_paused(at(5)));
        // One that was open all the time, and one that was opened again.
        assert_eq!(
            given_up.add(&[(1, at(2)), (2, at(6))], at(10)),
            [false, true]
        );
        assert!(given_up.is_paused(at(10)) && given_up.is_paused(at(19)));
        assert!(!given_up.is_paused(at(20)));
        assert_eq!(given_up.add(&[(2, at(21))], at(71)), [false]);
        assert_eq!(given_up.add(&[(2, at(72))], at(130)), [true]);
        assert!(!given_up.is_paused(at(140)));
    }

    #[test]
    fn the_thread_sleeps_without_deadlines() {
        let deadlines = Deadlines::start().unwrap();
        for _ in 0..1_000 {
            drop(deadlines.at(Instant::now() + Duration::from_millis(50), || ()));
        }
        // The watcher may wake during registration and once more for the last cancelled timer.
        // Measure only after it has seen that there are no deadlines left.
        let until = Instant::now() + Duration::from_secs(2);
        let looks = loop {
            let due = deadlines.shared.due();
            if due.looks_at.is_none() {
                break due.looks;
            }
            drop(due);
            assert!(Instant::now() < until, "the deadline thread did not settle");
            std::thread::sleep(Duration::from_millis(1));
        };
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(deadlines.looks(), looks);
        deadlines.close();
    }
}
