//! One thread that creates and drops indexes, runs `VACUUM` and makes checkpoints.
//!
//! None of this changes what anybody can read, so batches and queries go on meanwhile. Two things
//! must not meet somebody who writes, though: dropping an index, and beginning a new log. They get a
//! turn among those who write. They do not wait for open queries, which keep the pages of a dropped
//! index until they end. Only `VACUUM` waits for them, because it could remove little before.
//! **No query is ever held up for any of this.**
//!
//! The thread sleeps until there is something to do. An idle store does not wake up.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use fdb::CancelToken;

use crate::errors::Result;
use crate::own::Own;
use crate::turns::Source;
use crate::writer::Writer;

/// How many pages are cleaned before looking whether somebody wants to write. Takes about 1 ms.
const STEP_PAGES: usize = 16;
/// When to try again to drop an index if nobody knows what was in the way.
const RETRY: Duration = Duration::from_millis(100);
/// A log that is not longer than this is no reason to do anything after opening.
const SHORT_LOG_BYTES: u64 = 1 << 20;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Times {
    /// How long nobody must have written before cleaning begins.
    pub(crate) pause: Duration,
    /// No query is open for longer.
    pub(crate) query_open_time: Duration,
    /// After so many bytes in the log, a checkpoint does not wait for a pause.
    pub(crate) max_log_bytes: u64,
}

/// What was done since the store was opened.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Housekept {
    pub indexes_created: u64,
    pub indexes_dropped: u64,
    /// Tables that were cleaned completely.
    pub vacuums: u64,
    pub checkpoints: u64,
    /// A failed task can slow the store down or leave larger files. Check
    /// [`Store::needs_reopening`](crate::store::Store::needs_reopening) before retrying.
    pub last_error: Option<String>,
}

/// What the thread waits for. Closing and other indexes always wake it.
#[derive(Debug, Default)]
struct Sleep {
    until: Option<Instant>,
    /// Until no query is open.
    gap: bool,
    /// Until the current batch is done.
    write: bool,
}

impl Sleep {
    /// Whether something can be tried that should not be tried before `at`. If not, wait for that.
    fn is_over(&mut self, at: Instant) -> bool {
        let over = Instant::now() >= at;
        if !over {
            self.until(at);
        }
        over
    }

    fn until(&mut self, at: Instant) {
        self.until = Some(self.until.map_or(at, |until| until.min(at)));
    }
}

struct State {
    /// The names of the indexes that there should be.
    wanted: BTreeSet<String>,
    /// These have changed, so an index that has failed may work now.
    wanted_changed: bool,
    building: Option<(String, CancelToken)>,
    /// Whether a query has a transaction.
    queries: bool,
    /// Whether there was a moment without one since the last write. Queries that are open now do
    /// not keep any rows then that `VACUUM` could remove.
    gap: bool,
    writing: bool,
    last_write: Instant,
    /// Counts everything for which cleaning must stop.
    changes: u64,
    /// An app was refused because the database is full.
    full: bool,
    /// See [`Housekeeping::hold`].
    held: usize,
    closing: bool,
    /// `None` while the thread works.
    sleep: Option<Sleep>,
    /// [`Own::log_written`] when everything was clean.
    clean_at: u64,
    /// And at which number the next checkpoint does not wait any longer.
    log_due: u64,
    done: Housekept,
}

enum Task {
    Create(String, CancelToken),
    Drop(String),
    Checkpoint,
    /// `VACUUM` and a checkpoint. If it is urgent, also while others write.
    Clean {
        urgent: bool,
    },
}

/// What is known about a table.
struct Table {
    /// Rows to remove.
    dead: u64,
    /// The size when it was cleaned last. Reading all pages is only worth it for as many rows.
    pages: u64,
    /// How many pages are clean already, if this has begun.
    cleaned: Option<u64>,
}

/// What only the thread itself needs.
#[derive(Default)]
struct Notes {
    tables: BTreeMap<String, Table>,
    /// Indexes that could not be created or dropped. Tried again once something else has changed.
    failed: BTreeSet<String>,
    /// [`State::changes`] then.
    failed_at: u64,
    /// When to try again to drop an index.
    drop_at: Option<Instant>,
    /// When to try again to begin a new log. `None` if the last time has worked.
    log_at: Option<Instant>,
    /// Before that, a full database is no reason to clean again.
    room_at: Option<Instant>,
}

pub(crate) struct Housekeeping {
    own: Arc<Own>,
    times: Times,
    state: Mutex<State>,
    wake: Condvar,
    /// Held while finding out what the apps want, so that the latest answer counts.
    asking: Mutex<()>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

/// What others tell the thread.
impl Housekeeping {
    /// Does nothing before [`Self::start`].
    pub(crate) fn new(own: Arc<Own>, times: Times) -> Result<Arc<Self>> {
        let (bytes, written) = (own.log_bytes(), own.log_written());
        let state = State {
            wanted: own.wanted_indexes()?,
            wanted_changed: false,
            building: None,
            queries: false,
            gap: true,
            writing: false,
            last_write: Instant::now(),
            changes: 0,
            full: false,
            held: 0,
            closing: false,
            sleep: None,
            clean_at: if bytes > SHORT_LOG_BYTES {
                u64::MAX
            } else {
                written
            },
            log_due: (written + times.max_log_bytes).saturating_sub(bytes),
            done: Housekept::default(),
        };
        Ok(Arc::new(Self {
            own,
            times,
            state: Mutex::new(state),
            wake: Condvar::new(),
            asking: Mutex::new(()),
            thread: Mutex::new(None),
        }))
    }

    pub(crate) fn start(this: &Arc<Self>, writer: Arc<Writer>) -> std::io::Result<()> {
        let working = Arc::clone(this);
        let thread = std::thread::Builder::new()
            .name("frt-housekeeping".into())
            .spawn(move || working.work(&writer))?;
        *lock(&this.thread) = Some(thread);
        Ok(())
    }

    /// Stop what can be stopped, and wait for the rest.
    pub(crate) fn close(&self) {
        let mut state = lock(&self.state);
        state.closing = true;
        if let Some((_, token)) = &state.building {
            token.cancel();
        }
        self.wake(&mut state);
        drop(state);
        let thread = lock(&self.thread).take();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }

    fn wake(&self, state: &mut State) {
        state.sleep = None;
        self.wake.notify_all();
    }

    /// Whoever wants to write has their turn now.
    pub(crate) fn write_begins(&self) {
        let mut state = lock(&self.state);
        state.writing = true;
        state.changes += 1;
    }

    pub(crate) fn write_ended(&self) {
        let mut state = lock(&self.state);
        state.writing = false;
        self.written(&mut state);
    }

    /// Somebody else has written, such as the host.
    pub(crate) fn has_written(&self) {
        self.written(&mut lock(&self.state));
    }

    fn written(&self, state: &mut State) {
        let written = self.own.log_written();
        state.changes += 1;
        state.last_write = Instant::now();
        state.gap = !state.queries;
        // Most writes come during a pause that is counted already. Waking the thread each time
        // would be a waste.
        let (dirty, due) = (written != state.clean_at, written >= state.log_due);
        let wakes = |sleep: &Sleep| sleep.write || due || (dirty && sleep.until.is_none());
        if state.sleep.as_ref().is_some_and(wakes) {
            self.wake(state);
        }
    }

    /// The first query has begun, or the last one has ended.
    pub(crate) fn queries_open(&self, open: bool) {
        let mut state = lock(&self.state);
        state.queries = open;
        state.gap |= !open;
        if !open && state.sleep.as_ref().is_some_and(|sleep| sleep.gap) {
            self.wake(&mut state);
        }
    }

    /// An app was refused because the database is full.
    pub(crate) fn needs_room(&self) {
        let mut state = lock(&self.state);
        state.full = true;
        self.wake(&mut state);
    }

    /// Must be called after everything that can change which indexes the apps want.
    pub(crate) fn update_indexes(&self) -> Result<()> {
        self.has_written();
        let _asking = lock(&self.asking);
        let wanted = self.own.wanted_indexes()?;
        let mut state = lock(&self.state);
        if state.wanted == wanted {
            return Ok(());
        }
        state.wanted = wanted;
        state.wanted_changed = true;
        state.changes += 1;
        if let Some((name, token)) = &state.building
            && !state.wanted.contains(name)
        {
            token.cancel();
        }
        self.wake(&mut state);
        Ok(())
    }

    pub(crate) fn done(&self) -> Housekept {
        lock(&self.state).done.clone()
    }

    /// Whether the thread is doing something.
    #[cfg(test)]
    pub(crate) fn is_working(&self) -> bool {
        lock(&self.state).sleep.is_none()
    }

    /// Whether there is nothing to do, and nothing to wait for.
    pub(crate) fn is_quiet(&self) -> bool {
        let written = self.own.log_written();
        let state = lock(&self.state);
        let sleeps = (state.sleep.as_ref())
            .is_some_and(|sleep| sleep.until.is_none() && !sleep.gap && !sleep.write);
        sleeps && !state.writing && written == state.clean_at
    }

    /// Finish the current task, and begin no other one until the result is dropped.
    pub(crate) fn hold(&self) -> Held<'_> {
        let mut state = lock(&self.state);
        state.held += 1;
        state.changes += 1;
        self.wake(&mut state);
        while state.sleep.is_none() && !state.closing {
            drop(state);
            std::thread::sleep(Duration::from_micros(100));
            state = lock(&self.state);
        }
        Held(self)
    }
}

/// See [`Store::hold_housekeeping`](crate::store::Store::hold_housekeeping).
pub struct Held<'a>(&'a Housekeeping);

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.0.state);
        state.held -= 1;
        self.0.wake(&mut state);
    }
}

/// What the thread does.
impl Housekeeping {
    fn work(&self, writer: &Writer) {
        let mut notes = Notes::default();
        while let Some(task) = self.next(&mut notes) {
            let result = catch_unwind(AssertUnwindSafe(|| self.run(&task, &mut notes, writer)));
            let error = match result {
                Ok(Ok(())) => continue,
                Ok(Err(err)) => err.to_string(),
                Err(panic) => {
                    let text = (panic.downcast_ref::<&str>().copied())
                        .or_else(|| panic.downcast_ref::<String>().map(String::as_str));
                    format!("panic: {}", text.unwrap_or("?"))
                }
            };
            self.give_up(&task, &mut notes, error);
        }
    }

    /// Wait for the next task. `None` if the store closes.
    fn next(&self, notes: &mut Notes) -> Option<Task> {
        let mut state = lock(&self.state);
        while !state.closing {
            let sleep = if state.held > 0 || self.own.must_reopen() {
                Sleep::default()
            } else if self.own.is_doubtful() {
                // A batch is being saved right now.
                Sleep {
                    write: true,
                    ..Sleep::default()
                }
            } else {
                match self.choose(&mut state, notes) {
                    Ok(task) => return Some(task),
                    Err(sleep) => sleep,
                }
            };
            let until = sleep.until;
            state.sleep = Some(sleep);
            state = match until {
                None => (self.wake.wait(state)).unwrap_or_else(|err| err.into_inner()),
                Some(at) => {
                    let time = at.saturating_duration_since(Instant::now());
                    let result = self.wake.wait_timeout(state, time);
                    result.unwrap_or_else(|err| err.into_inner()).0
                }
            };
            state.sleep = None;
        }
        None
    }

    fn choose(&self, state: &mut State, notes: &mut Notes) -> std::result::Result<Task, Sleep> {
        let now = Instant::now();
        let written = self.own.log_written();
        let mut sleep = Sleep::default();
        if std::mem::take(&mut state.full) && notes.room_at.is_none_or(|at| at <= now) {
            notes.room_at = Some(now + self.times.pause);
            return Ok(Task::Clean { urgent: true });
        }
        if written >= state.log_due || (notes.log_at).is_some_and(|at| sleep.is_over(at)) {
            return Ok(Task::Checkpoint);
        }

        if std::mem::take(&mut state.wanted_changed) {
            notes.failed.clear();
        }
        let there = self.own.app_indexes();
        let possible = |name: &&String| !notes.failed.contains(*name);
        if let Some(name) = state.wanted.difference(&there).find(possible) {
            let (name, token) = (name.clone(), CancelToken::new());
            state.building = Some((name.clone(), token.clone()));
            return Ok(Task::Create(name, token));
        }
        if let Some(name) = there.difference(&state.wanted).find(possible)
            && sleep.is_over(notes.drop_at.unwrap_or(now))
        {
            return Ok(Task::Drop(name.clone()));
        }

        if written != state.clean_at {
            let mut due = state.last_write + self.times.pause;
            if !state.gap && now >= due {
                // Queries from before the last write still need the old rows.
                due = state.last_write + self.times.query_open_time.max(self.times.pause);
                sleep.gap = true;
            }
            if state.writing {
                sleep.write = true;
            } else if now >= due {
                return Ok(Task::Clean { urgent: false });
            } else {
                sleep.until(due);
            }
        }
        Err(sleep)
    }

    fn run(&self, task: &Task, notes: &mut Notes, writer: &Writer) -> fdb::Result<()> {
        match task {
            Task::Create(name, token) => {
                let result = self.own.create_index(name, token);
                let mut state = lock(&self.state);
                state.building = None;
                match result {
                    Ok(()) => state.done.indexes_created += 1,
                    // Nobody wants it anymore, or the store closes.
                    Err(fdb::Error::Cancelled) if token.is_cancelled() => {}
                    Err(err) => return Err(err),
                }
            }
            Task::Drop(name) => {
                let wanted = name.clone();
                let gone = writer.run(Source::Housekeeping, move |own| own.drop_index(&wanted));
                if gone.transpose()? == Some(true) {
                    notes.drop_at = None;
                    let mut state = lock(&self.state);
                    state.done.indexes_dropped += 1;
                    // Like old rows, its pages stay as long as the queries that are open now. The
                    // checkpoint after them makes the pages free.
                    if state.queries {
                        state.gap = false;
                        state.last_write = Instant::now();
                    }
                } else {
                    notes.drop_at = Some(Instant::now() + RETRY);
                }
            }
            Task::Checkpoint => {
                let (changes, was_clean) = {
                    let state = lock(&self.state);
                    (state.changes, state.clean_at == self.own.log_written())
                };
                self.checkpoint(notes, writer)?;
                if was_clean {
                    self.is_clean_since(changes);
                }
            }
            Task::Clean { urgent } => self.clean(*urgent, notes, writer)?,
        }
        Ok(())
    }

    /// A task has failed. It must not be repeated at once, and an idle store must not try it again
    /// and again.
    fn give_up(&self, task: &Task, notes: &mut Notes, error: String) {
        let written = self.own.log_written();
        let mut state = lock(&self.state);
        match task {
            Task::Create(name, _) | Task::Drop(name) => {
                state.building = None;
                notes.failed.insert(name.clone());
                notes.failed_at = state.changes;
            }
            Task::Checkpoint | Task::Clean { .. } => {
                state.clean_at = written;
                state.log_due = written + self.times.max_log_bytes;
                notes.log_at = None;
            }
        }
        state.done.last_error = Some(error);
    }

    /// Nothing is left to do, unless somebody has begun to write since `changes`.
    fn is_clean_since(&self, changes: u64) -> bool {
        let written = self.own.log_written();
        let mut state = lock(&self.state);
        if state.changes == changes {
            state.clean_at = written;
        }
        state.changes == changes
    }

    fn checkpoint(&self, notes: &mut Notes, writer: &Writer) -> fdb::Result<()> {
        let mut new_log = self.own.checkpoint()?;
        if !new_log && !self.own.must_reopen() {
            // Usually a batch was in the way. All others wait for this one, but there is little left
            // to do.
            let again = writer.run(Source::Housekeeping, Own::checkpoint);
            new_log = again.transpose()?.unwrap_or(false);
        }
        notes.log_at = (!new_log).then(|| Instant::now() + self.times.pause);
        let written = self.own.log_written();
        let mut state = lock(&self.state);
        state.log_due = written + self.times.max_log_bytes;
        state.done.checkpoints += 1;
        Ok(())
    }

    fn clean(&self, urgent: bool, notes: &mut Notes, writer: &Writer) -> fdb::Result<()> {
        let (changes, gap) = {
            let state = lock(&self.state);
            (state.changes, state.gap)
        };
        let must_stop = || {
            let state = lock(&self.state);
            state.closing || self.own.must_reopen() || (!urgent && state.changes != changes)
        };
        for (name, dead) in self.own.take_dead() {
            // Nobody knows what was left when the database was closed.
            let table = notes.tables.entry(name).or_insert(Table {
                dead: 1,
                pages: 0,
                cleaned: None,
            });
            table.dead += dead;
        }
        for (name, table) in &mut notes.tables {
            let worth_it = table.dead > 0 && (urgent || table.dead >= table.pages);
            if table.cleaned.is_none() && !worth_it {
                continue;
            }
            if table.cleaned.is_none() {
                table.cleaned = Some(0);
                // Otherwise, older queries can still keep some of these rows.
                if gap || !urgent {
                    table.dead = 0;
                }
            }
            loop {
                if must_stop() {
                    return Ok(());
                }
                let step = self.own.vacuum_step(name, STEP_PAGES)?;
                let cleaned = table.cleaned.unwrap_or(0) + step.stats.pages_scanned as u64;
                table.cleaned = Some(cleaned);
                if step.done {
                    table.cleaned = None;
                    table.pages = cleaned;
                    break;
                }
            }
            lock(&self.state).done.vacuums += 1;
        }
        if must_stop() {
            return Ok(());
        }
        self.checkpoint(notes, writer)?;
        // fdb plans most queries again itself when their tables have grown, but not recursive ones.
        self.own.renew_plans();
        if self.is_clean_since(changes) && notes.failed_at != changes {
            notes.failed.clear();
        }
        Ok(())
    }
}
