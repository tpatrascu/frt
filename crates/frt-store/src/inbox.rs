//! What others have to say to the thread that follows changes.
//!
//! Nobody waits for it here, and it waits for nobody. An app can only fill this up to its limit of
//! live queries.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread::Thread;

use crate::answer::Answer;
use frt_ipc::BatchId;

use crate::bundle::{Bundle, LiveId};
use crate::live::LiveKey;
use crate::regions::Stored;
use crate::source::{Done, Failed};

/// The live queries that an app can have.
pub const MAX_LIVE: usize = 100;

/// Called on the thread that follows changes, so it must only pass on what it gets.
pub(crate) type Taker = Box<dyn FnOnce(Result<Bundle<Stored>, Answer>) + Send>;

/// The app asks for a bundle.
pub(crate) struct Take {
    /// Batches that it no longer uses.
    pub(crate) released: Vec<BatchId>,
    pub(crate) taker: Taker,
}

/// Somebody has woken the thread since it last looked.
const WOKEN: u8 = 1;
/// The thread must end. Never taken back.
const CLOSED: u8 = 2;

/// Wakes a thread without a lock, or ends it.
///
/// Both are in one number, and the thread only sleeps while it is zero. So it cannot miss that it
/// must end, whatever else wakes it at the same moment.
#[derive(Default)]
pub(crate) struct Wake {
    state: AtomicU8,
    thread: OnceLock<Thread>,
}

impl Wake {
    /// Must come before anybody can wake it.
    pub(crate) fn belongs_to(&self, thread: Thread) {
        let _ = self.thread.set(thread);
    }

    pub(crate) fn wake(&self) {
        self.set(WOKEN);
    }

    pub(crate) fn close(&self) {
        self.set(CLOSED);
    }

    fn set(&self, bit: u8) {
        // Otherwise, it is awake already, or somebody else is just waking it.
        if self.state.fetch_or(bit, Ordering::AcqRel) == 0
            && let Some(thread) = self.thread.get()
        {
            thread.unpark();
        }
    }

    /// Whether somebody has woken it since the last call, and whether it must end.
    pub(crate) fn take(&self) -> (bool, bool) {
        let before = self.state.fetch_and(!WOKEN, Ordering::AcqRel);
        (before & WOKEN != 0, before & CLOSED != 0)
    }

    /// Returns at once if it must end.
    pub(crate) fn sleep(&self) {
        while self.state.load(Ordering::Acquire) == 0 {
            std::thread::park();
        }
    }
}

/// A job that has ended.
pub(crate) struct Ended {
    pub(crate) job: u64,
    pub(crate) result: Result<Done, Failed>,
}

#[derive(Default)]
struct State {
    /// The numbers of the queries. Contains also those that are over, until the app knows that.
    lives: BTreeMap<LiveId, usize>,
    last: u32,
    /// The keys that queries should have now, or `None` if they should go. Only what has changed.
    wishes: BTreeMap<LiveId, Option<Arc<LiveKey>>>,
    ended: Vec<Ended>,
    take: Option<Take>,
    /// Released by an app that takes the rest of a bundle.
    released: Vec<BatchId>,
    /// From the call until its answer.
    taking: bool,
    /// The app does not need the group anymore, or it has failed.
    closed: bool,
    /// There was a panic. The app gets `Internal` from now on.
    failed: bool,
    /// Nobody reads this anymore.
    over: bool,
}

impl State {
    /// What the app gets for every call, once the group is over.
    fn refusal(&self) -> Option<Answer> {
        if self.failed {
            Some(Answer::Internal)
        } else {
            self.over.then_some(Answer::Closed)
        }
    }
}

#[derive(Default)]
pub(crate) struct News {
    pub(crate) wishes: BTreeMap<LiveId, Option<Arc<LiveKey>>>,
    pub(crate) ended: Vec<Ended>,
    pub(crate) take: Option<Take>,
    pub(crate) released: Vec<BatchId>,
    pub(crate) closed: bool,
}

impl News {
    pub(crate) fn is_empty(&self) -> bool {
        self.wishes.is_empty() && self.ended.is_empty() && self.take.is_none() && !self.closed
    }
}

pub(crate) struct Inbox {
    state: Mutex<State>,
    wake: Arc<Wake>,
}

impl Inbox {
    pub(crate) fn new(wake: Arc<Wake>) -> Self {
        Self {
            state: Mutex::default(),
            wake,
        }
    }

    pub(crate) fn wake(&self) -> &Arc<Wake> {
        &self.wake
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub(crate) fn add(&self, key: Arc<LiveKey>) -> Result<LiveId, Answer> {
        let mut state = self.state();
        if let Some(answer) = state.refusal() {
            return Err(answer);
        }
        if state.lives.len() >= MAX_LIVE {
            return Err(Answer::Busy);
        }
        state.last = state.last.checked_add(1).ok_or(Answer::Closed)?;
        let live = LiveId(state.last);
        state.lives.insert(live, key.number);
        state.wishes.insert(live, Some(key));
        drop(state);
        self.wake.wake();
        Ok(live)
    }

    pub(crate) fn number(&self, live: LiveId) -> Result<usize, Answer> {
        let state = self.state();
        if let Some(answer) = state.refusal() {
            return Err(answer);
        }
        state.lives.get(&live).copied().ok_or(Answer::NotFound)
    }

    pub(crate) fn change(&self, live: LiveId, key: Arc<LiveKey>) -> Result<(), Answer> {
        let mut state = self.state();
        if let Some(answer) = state.refusal() {
            return Err(answer);
        }
        // It may have ended since `number`.
        if !state.lives.contains_key(&live) {
            return Err(Answer::NotFound);
        }
        state.wishes.insert(live, Some(key));
        drop(state);
        self.wake.wake();
        Ok(())
    }

    pub(crate) fn remove(&self, live: LiveId) {
        let mut state = self.state();
        if state.lives.remove(&live).is_some() && !state.over {
            state.wishes.insert(live, None);
            drop(state);
            self.wake.wake();
        }
    }

    /// Does not wake the thread, because nothing waits for it.
    pub(crate) fn release(&self, batches: Vec<BatchId>) {
        self.state().released.extend(batches);
    }

    pub(crate) fn take(&self, released: Vec<BatchId>, taker: Taker) {
        let mut state = self.state();
        let refused = if let Some(answer) = state.refusal() {
            answer
        } else if state.taking {
            Answer::Busy
        } else {
            state.taking = true;
            state.take = Some(Take { released, taker });
            drop(state);
            self.wake.wake();
            return;
        };
        drop(state);
        taker(Err(refused));
    }

    /// Before the answer, so that whoever gets it can ask again at once. The queries in `ended` are
    /// forgotten.
    pub(crate) fn taken(&self, ended: &[LiveId]) {
        let mut state = self.state();
        state.taking = false;
        for live in ended {
            state.lives.remove(live);
            state.wishes.remove(live);
        }
    }

    pub(crate) fn close(&self) {
        self.state().closed = true;
        self.wake.wake();
    }

    /// Close the group because of a panic. Jobs can still say how they ended, so that their views
    /// are dropped. Returns who waits for a bundle and is not known to the thread yet.
    pub(crate) fn fail(&self) -> Option<Taker> {
        let mut state = self.state();
        (state.closed, state.failed) = (true, true);
        state.take.take().map(|take| take.taker)
    }

    pub(crate) fn news(&self) -> News {
        let mut state = self.state();
        News {
            wishes: std::mem::take(&mut state.wishes),
            ended: std::mem::take(&mut state.ended),
            take: state.take.take(),
            released: std::mem::take(&mut state.released),
            closed: state.closed,
        }
    }

    /// Nobody reads this anymore.
    pub(crate) fn end(&self) {
        let mut state = self.state();
        state.over = true;
        let (take, ended) = (state.take.take(), std::mem::take(&mut state.ended));
        drop(state);
        drop(ended);
        if let Some(take) = take {
            (take.taker)(Err(Answer::Closed));
        }
    }

    fn job_ended(&self, ended: Ended) {
        let mut state = self.state();
        if !state.over {
            state.ended.push(ended);
            drop(state);
            self.wake.wake();
        }
    }
}

/// Tells how a job has ended, also if it never began or if there was a panic in it.
pub(crate) struct Reply {
    inbox: Arc<Inbox>,
    job: u64,
    sent: bool,
}

impl Reply {
    pub(crate) fn new(inbox: Arc<Inbox>, job: u64) -> Self {
        Self {
            inbox,
            job,
            sent: false,
        }
    }

    pub(crate) fn send(mut self, result: Result<Done, Failed>) -> Result<(), Answer> {
        let answer = match result {
            Ok(_) => Ok(()),
            Err(Failed::Outdated) => Err(Answer::Revoked),
            Err(Failed::With(answer)) => Err(answer),
        };
        self.sent = true;
        let job = self.job;
        self.inbox.job_ended(Ended { job, result });
        answer
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if !self.sent {
            let (job, result) = (self.job, Err(Failed::With(Answer::Internal)));
            self.inbox.job_ended(Ended { job, result });
        }
    }
}
