//! A fixed number of threads that run the queries of all apps.
//!
//! A query is a task that computes one batch at a time. In between, its thread can serve others,
//! and any thread can go on with it. So a receiver that reads slowly, or never, occupies none.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::task::{Context, Poll, Waker};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use fdb::{CancelToken, ExecBatch, PreparedStatement, SqlBatchStream};

use crate::answer::{Answer, answer, answer_to_preparing_again, is_index_gone, is_outdated};
use crate::app::{Inner, REPEATS, UserSession};
use crate::grant::{AppId, Rights};
use crate::housekeeping::Housekeeping;
use crate::limits::{Deadline, Deadlines};
use crate::regions::divide;

/// Queries of an app that can hold a version of the database or rows that nobody has read.
const MAX_OPEN: usize = 4;
/// Those and the ones that wait. The next one gets `Busy`.
const MAX_CALLS: usize = 32;
/// The work for live queries that an app can have besides. It counts as open queries too, so more
/// would only wait.
pub(crate) const MAX_JOBS: usize = MAX_OPEN;
/// A query pauses while more than this waits for the receiver, whatever it has allowed.
const MAX_UNREAD_BYTES: usize = 1 << 20;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

/// What a query has computed since its thread began with it.
#[derive(Default)]
struct Output {
    version: Option<u64>,
    batch: Option<ExecBatch>,
    /// With which the batch was read.
    rights: Option<Arc<Rights>>,
}

/// Rows on their way to an app.
pub(crate) struct Found {
    pub(crate) version: u64,
    /// With which they were read.
    pub(crate) rights: Arc<Rights>,
    pub(crate) batch: ExecBatch,
}

/// Why a [`Sink`] has not taken some rows.
pub(crate) enum Refused {
    /// The app has to release something first. Then the same rows come again.
    Full(Box<Found>),
    Failed(Answer),
}

/// Rows that wait for room, and the result of their query if it has computed everything.
struct Held {
    found: Found,
    result: Option<Result<(), Answer>>,
}

/// Where the rows of a query go if there is no [`QueryRows`]. Called on the threads for queries, one
/// call after the other. Nothing is called anymore once the app has ended the query.
pub(crate) trait Sink: Send {
    /// Returns how much of what the app has allowed this has used up.
    fn rows(&mut self, found: Found) -> Result<u64, Refused>;

    /// Nothing follows. The version is not known if the query has not begun.
    fn end(&mut self, version: Option<u64>, result: Result<(), Answer>);
}

/// What a thread computes for a live query. Gets the token that ends it.
pub(crate) type Job = Box<dyn FnOnce(CancelToken) -> Task + Send>;

enum What {
    /// A registered query, for a [`QueryRows`].
    Query,
    /// The same for somebody who does not wait for it. Its batches are divided into parts of so many
    /// bytes.
    Stream(Mutex<Box<dyn Sink>>, usize),
    /// Reports its result itself. Taken by the thread that begins with it.
    Job(Mutex<Option<Job>>),
}

struct Call {
    app: Arc<Inner>,
    what: What,
    number: usize,
    params: Vec<fdb::Value>,
    token: CancelToken,
    /// Nobody waits for the result, so its failure is not worth a line in the log.
    unwanted: AtomicBool,
    held: Mutex<Option<Held>>,
    /// The version of the rows, once a [`What::Stream`] knows it.
    version: OnceLock<u64>,
    /// The app has ended a [`What::Stream`], or its sink knows the end.
    ended: AtomicBool,
    output: Mutex<Output>,
}

impl Call {
    /// Those of the app now, if somebody has to compare them later.
    fn rights(&self) -> Option<Arc<Rights>> {
        let all = matches!(self.what, What::Stream(..)).then(|| self.app.own.keep_rights());
        all.and_then(|all| all.get(&self.app.id).cloned())
    }

    /// What a stream has computed for its sink.
    fn found(&self, output: &mut Output) -> Option<Found> {
        if !matches!(self.what, What::Stream(..)) {
            return None;
        }
        if let Some(version) = output.version {
            let _ = self.version.set(version);
        }
        Some(Found {
            version: self.version.get().copied()?,
            batch: output.batch.take()?,
            // Without them, the app is gone. The stream learns that itself.
            rights: output.rights.take()?,
        })
    }

    /// Give rows to the sink. Returns how much of what is allowed they use up.
    fn pass_on(&self, found: Found) -> Result<i64, Refused> {
        let What::Stream(sink, _) = &self.what else {
            return Ok(0);
        };
        if self.ended.load(Ordering::Acquire) {
            return Ok(0);
        }
        let used = catch_unwind(AssertUnwindSafe(|| lock(sink).rows(found)));
        let used = used.unwrap_or_else(|_| {
            self.app.write_text("panic while passing on rows");
            Err(Refused::Failed(Answer::Internal))
        })?;
        Ok(i64::try_from(used).unwrap_or(i64::MAX))
    }

    /// Tell the sink of a stream, unless it knows it or the app does not care anymore.
    fn end(&self, result: Result<(), Answer>) {
        if let What::Stream(sink, _) = &self.what
            && !self.ended.swap(true, Ordering::AcqRel)
        {
            let version = self.version.get().copied();
            let _ = catch_unwind(AssertUnwindSafe(|| lock(sink).end(version, result)));
        }
    }
}

pub(crate) type Task = Pin<Box<dyn Future<Output = Result<(), Answer>> + Send>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Has not begun.
    Waiting,
    /// Waits for a thread.
    Ready,
    Running,
    /// Waits for the receiver.
    Paused,
    /// Has computed everything, or failed.
    Over,
}

struct Running {
    call: Arc<Call>,
    state: State,
    /// Not there before it begins, while a thread has it, and when it is over.
    task: Option<Task>,
    /// How long it may still compute.
    time: Duration,
    /// Ends the query even if it is paused. From its beginning until it is over.
    open: Option<Deadline>,
    /// It must go on to notice that it was cancelled.
    cancelled: bool,
    /// Nobody will read the rest.
    abandoned: bool,
    /// Its rows have to wait until the app releases others, which it has done so often.
    stuck: bool,
    releases: u64,
    /// How many bytes the receiver still allows. The last batch can exceed it.
    allowed: i64,
    unread: VecDeque<(ExecBatch, usize)>,
    unread_bytes: usize,
    version: Option<u64>,
    result: Option<Result<(), Answer>>,
    changed: Arc<Condvar>,
}

impl Running {
    fn can_go_on(&self) -> bool {
        let allowed = self.allowed > 0 && self.unread_bytes < MAX_UNREAD_BYTES;
        self.cancelled || (allowed && !self.stuck)
    }

    /// Whether it can have a transaction.
    fn reads(&self) -> bool {
        matches!(self.state, State::Ready | State::Running | State::Paused)
    }

    /// Whether it counts for [`MAX_OPEN`].
    fn is_open(&self) -> bool {
        self.reads() || (self.state == State::Over && !self.unread.is_empty() && !self.abandoned)
    }
}

/// The queries of one app.
#[derive(Default)]
struct Calls {
    waiting: VecDeque<u64>,
    ready: VecDeque<u64>,
    count: usize,
    /// How many of them are jobs.
    jobs: usize,
    open: usize,
    running: usize,
    /// When a thread last served the app, in calls of all apps.
    served: u64,
}

struct All {
    housekeeping: Arc<Housekeeping>,
    next: u64,
    queries: BTreeMap<u64, Running>,
    /// Only apps that have queries.
    apps: BTreeMap<AppId, Calls>,
    /// Queries that can have a transaction.
    reading: usize,
    running: usize,
    served: u64,
    closing: bool,
}

impl All {
    fn new(housekeeping: Arc<Housekeeping>) -> Self {
        Self {
            housekeeping,
            next: 0,
            queries: BTreeMap::new(),
            apps: BTreeMap::new(),
            reading: 0,
            running: 0,
            served: 0,
            closing: false,
        }
    }

    /// The query that a free thread should serve next.
    fn choose(&self, threads: usize) -> Option<(AppId, u64)> {
        let free = threads - self.running;
        let mut best: Option<((usize, u64), AppId, u64)> = None;
        for (&app, calls) in &self.apps {
            let begins = || (calls.waiting.front()).filter(|_| calls.open < MAX_OPEN);
            let Some(&id) = calls.ready.front().or_else(begins) else {
                continue;
            };
            // An app never takes the last free thread while it has another one.
            if calls.running > 0 && free < 2 {
                continue;
            }
            let rank = (calls.running, calls.served);
            if best.is_none_or(|(other, ..)| rank < other) {
                best = Some((rank, app, id));
            }
        }
        best.map(|(_, app, id)| (app, id))
    }

    /// Change a query, and count it again.
    fn change<T>(&mut self, id: u64, change: impl FnOnce(&mut Running) -> T) -> Option<T> {
        let query = self.queries.get_mut(&id)?;
        let calls = self.apps.entry(query.call.app.id).or_default();
        let (state, open, reads) = (query.state, query.is_open(), query.reads());
        let result = change(query);
        if query.state == State::Paused && query.can_go_on() {
            query.state = State::Ready;
        }
        calls.open = calls.open + usize::from(query.is_open()) - usize::from(open);
        let before = self.reading;
        self.reading = before + usize::from(query.reads()) - usize::from(reads);
        if (before == 0) != (self.reading == 0) {
            self.housekeeping.queries_open(self.reading > 0);
        }
        if state != query.state {
            match state {
                State::Waiting => calls.waiting.retain(|other| *other != id),
                State::Ready => calls.ready.retain(|other| *other != id),
                State::Running => {
                    calls.running -= 1;
                    self.running -= 1;
                }
                State::Paused | State::Over => {}
            }
            match query.state {
                State::Waiting => calls.waiting.push_back(id),
                State::Ready => calls.ready.push_back(id),
                State::Running => {
                    calls.running += 1;
                    self.running += 1;
                    self.served += 1;
                    calls.served = self.served;
                }
                State::Paused | State::Over => {}
            }
        }
        Some(result)
    }

    /// Forget a query that is over.
    fn remove(&mut self, id: u64) -> Option<Running> {
        let query = self.queries.remove(&id)?;
        let app = query.call.app.id;
        if let Some(calls) = self.apps.get_mut(&app) {
            calls.waiting.retain(|other| *other != id);
            calls.open -= usize::from(query.is_open());
            calls.count -= 1;
            calls.jobs -= usize::from(matches!(query.call.what, What::Job(_)));
            if calls.count == 0 {
                self.apps.remove(&app);
            }
        }
        Some(query)
    }
}

#[cfg(test)]
type Hook = Box<dyn Fn(AppId, usize) + Send + Sync>;

pub(crate) struct Reader {
    all: Mutex<All>,
    /// There may be work for a thread.
    work: Condvar,
    threads: usize,
    open_time: Duration,
    deadlines: Deadlines,
    handles: Mutex<Vec<JoinHandle<()>>>,
    /// Runs before each batch.
    #[cfg(test)]
    pub(crate) hook: Mutex<Option<Hook>>,
}

impl Reader {
    pub(crate) fn new(
        threads: usize,
        open_time: Duration,
        housekeeping: Arc<Housekeeping>,
    ) -> std::io::Result<Arc<Self>> {
        let threads = threads.max(1);
        let reader = Arc::new(Self {
            all: Mutex::new(All::new(housekeeping)),
            work: Condvar::new(),
            threads,
            open_time,
            deadlines: Deadlines::start()?,
            handles: Mutex::default(),
            #[cfg(test)]
            hook: Mutex::new(None),
        });
        for number in 0..threads {
            let working = Arc::clone(&reader);
            let handle = std::thread::Builder::new()
                .name(format!("frt-reader-{number}"))
                .spawn(move || working.work());
            match handle {
                Ok(handle) => lock(&reader.handles).push(handle),
                Err(err) => {
                    reader.close();
                    return Err(err);
                }
            }
        }
        Ok(reader)
    }

    pub(crate) fn deadlines(&self) -> &Deadlines {
        &self.deadlines
    }

    /// End all queries and threads.
    pub(crate) fn close(&self) {
        let mut all = lock(&self.all);
        all.closing = true;
        for query in all.queries.values() {
            query.call.unwanted.store(true, Ordering::Relaxed);
            query.call.token.cancel();
        }
        drop(all);
        self.work.notify_all();
        for handle in std::mem::take(&mut *lock(&self.handles)) {
            let _ = handle.join();
        }
        self.deadlines.close();
        let mut all = lock(&self.all);
        let mut tasks = Vec::new();
        let ids: Vec<_> = all.queries.keys().copied().collect();
        let mut removed = Vec::new();
        for id in ids {
            let abandoned = all.change(id, |query| {
                tasks.push((query.task.take(), query.open.take()));
                if query.state != State::Over {
                    query.state = State::Over;
                    query.result = Some(Err(Answer::Closed));
                }
                query.changed.notify_all();
                query.abandoned
            });
            // No QueryRows will remove a job or a stream. Leaving it here would keep
            // Reader -> Call -> Inner -> Reader and the database lock alive.
            if abandoned == Some(true)
                && let Some(query) = all.remove(id)
            {
                removed.push(query);
            }
        }
        drop(all);
        drop(tasks);
        for query in removed {
            query.call.end(Err(Answer::Closed));
        }
    }

    pub(crate) fn start(
        this: &Arc<Self>,
        app: &Arc<Inner>,
        number: usize,
        params: Vec<fdb::Value>,
        bytes: u64,
    ) -> Result<QueryRows, Answer> {
        // Without a first batch, nobody would know that the query exists.
        let allowed = i64::try_from(bytes).unwrap_or(i64::MAX).max(1);
        let id = this.add(app, What::Query, (number, params), allowed)?;
        Ok(QueryRows {
            reader: Arc::clone(this),
            id,
            version: None,
            over: false,
        })
    }

    /// The same for a `sink`. It may use up `allowed` in its own unit.
    pub(crate) fn start_stream(
        this: &Arc<Self>,
        app: &Arc<Inner>,
        number: usize,
        params: Vec<fdb::Value>,
        allowed: i64,
        (sink, most): (Box<dyn Sink>, usize),
    ) -> Result<StreamHandle, Answer> {
        let what = What::Stream(Mutex::new(sink), most);
        let id = this.add(app, what, (number, params), allowed)?;
        Ok(StreamHandle {
            reader: Arc::clone(this),
            id,
        })
    }

    /// Run something for a live query, with the time and the turn of a query of this app. The
    /// caller should not have more than [`MAX_JOBS`] of them for one app.
    pub(crate) fn start_job(
        this: &Arc<Self>,
        app: &Arc<Inner>,
        job: Job,
    ) -> Result<JobHandle, Answer> {
        let what = What::Job(Mutex::new(Some(job)));
        let id = this.add(app, what, (0, Vec::new()), i64::MAX)?;
        Ok(JobHandle {
            reader: Arc::clone(this),
            id,
        })
    }

    fn add(
        &self,
        app: &Arc<Inner>,
        what: What,
        (number, params): (usize, Vec<fdb::Value>),
        allowed: i64,
    ) -> Result<u64, Answer> {
        let is_job = matches!(what, What::Job(_));
        let is_read = matches!(what, What::Query);
        let mut all = lock(&self.all);
        if all.closing {
            return Err(Answer::Closed);
        }
        let calls = all.apps.entry(app.id).or_default();
        if !is_job && calls.count - calls.jobs >= MAX_CALLS {
            return Err(Answer::Busy);
        }
        let id = all.next;
        all.next += 1;
        let calls = all.apps.entry(app.id).or_default();
        calls.count += 1;
        calls.jobs += usize::from(is_job);
        calls.waiting.push_back(id);
        let query = Running {
            call: Arc::new(Call {
                app: Arc::clone(app),
                what,
                number,
                params,
                token: CancelToken::new(),
                unwanted: AtomicBool::new(false),
                held: Mutex::default(),
                version: OnceLock::new(),
                ended: AtomicBool::new(false),
                output: Mutex::default(),
            }),
            state: State::Waiting,
            task: None,
            time: app.shared.query_time(),
            open: None,
            cancelled: false,
            // Nobody reads anything from the others, so they are forgotten once they are over.
            abandoned: !is_read,
            stuck: false,
            releases: 0,
            allowed,
            unread: VecDeque::new(),
            unread_bytes: 0,
            version: None,
            result: None,
            changed: Arc::new(Condvar::new()),
        };
        all.queries.insert(id, query);
        drop(all);
        self.work.notify_one();
        Ok(id)
    }

    /// End a job. One that has not begun never does.
    fn cancel_job(&self, id: u64) {
        let mut all = lock(&self.all);
        let waiting = all.change(id, |query| {
            query.cancelled = true;
            query.call.unwanted.store(true, Ordering::Relaxed);
            query.call.token.cancel();
            query.state == State::Waiting
        });
        let removed = (waiting == Some(true)).then(|| all.remove(id));
        drop(all);
        drop(removed);
        self.work.notify_one();
    }

    /// End a query, even if it is paused.
    fn cancel(&self, id: u64) {
        let mut all = lock(&self.all);
        all.change(id, |query| {
            query.cancelled = true;
            query.call.token.cancel();
        });
        drop(all);
        self.work.notify_one();
    }

    fn allow(&self, id: u64, amount: u64) {
        let amount = i64::try_from(amount).unwrap_or(i64::MAX);
        lock(&self.all).change(id, |query| {
            query.allowed = query.allowed.saturating_add(amount);
        });
        self.work.notify_one();
    }

    /// End a query whose result nobody wants anymore.
    fn abandon(&self, id: u64) {
        let mut all = lock(&self.all);
        let running = all.change(id, |query| {
            query.abandoned = true;
            query.cancelled = true;
            query.call.unwanted.store(true, Ordering::Relaxed);
            query.call.ended.store(true, Ordering::Release);
            query.call.token.cancel();
            !matches!(query.state, State::Waiting | State::Over)
        });
        let removed = (running == Some(false)).then(|| all.remove(id));
        drop(all);
        drop(removed);
        self.work.notify_one();
    }

    /// What a thread does until the end.
    fn work(self: &Arc<Self>) {
        let mut all = lock(&self.all);
        while !all.closing {
            let Some((_, id)) = all.choose(self.threads) else {
                all = (self.work.wait(all)).unwrap_or_else(|err| err.into_inner());
                continue;
            };
            let chosen = all.change(id, |query| {
                query.state = State::Running;
                let task = query.task.take();
                (Arc::clone(&query.call), task, query.time, query.releases)
            });
            // Whoever has started this query woke only one thread.
            if all.choose(self.threads).is_some() {
                self.work.notify_one();
            }
            let Some((call, task, time, releases)) = chosen else {
                continue;
            };
            drop(all);

            let held = lock(&call.held).take();
            let (mut task, mut open) = (task, None);
            let (mut result, used, output, found) = match held {
                Some(Held { found, result }) => {
                    (result, Duration::ZERO, Output::default(), Some(found))
                }
                None => {
                    let mut running = task.take().unwrap_or_else(|| {
                        open = Some(self.end_later(id));
                        let job = match &call.what {
                            What::Query | What::Stream(..) => None,
                            What::Job(job) => lock(job).take(),
                        };
                        match job {
                            Some(job) => job(call.token.clone()),
                            None => Box::pin(run(Arc::clone(&call))),
                        }
                    });
                    let (result, used) = self.compute(&call, &mut running, time);
                    task = Some(running);
                    let mut output = std::mem::take(&mut *lock(&call.output));
                    let found = call.found(&mut output);
                    (result, used, output, found)
                }
            };
            if result.is_some() {
                // Gives the version free before the receiver learns that the query is over.
                discard(&mut task);
            }
            let mut stuck = false;
            let passed = found.map_or(Ok(0), |found| call.pass_on(found));
            let taken = passed.unwrap_or_else(|refused| {
                match refused {
                    Refused::Full(found) if !call.token.is_cancelled() => {
                        stuck = true;
                        let result = result.take();
                        *lock(&call.held) = Some(Held {
                            found: *found,
                            result,
                        });
                    }
                    Refused::Full(_) => result = Some(Err(Answer::Timeout)),
                    Refused::Failed(answer) => result = Some(Err(answer)),
                }
                0
            });
            if result.is_some() {
                discard(&mut task);
            }

            all = lock(&self.all);
            // Closing has cancelled it, and not a limit.
            let closed = all.closing && result.is_some_and(|result| result.is_err());
            let result = if closed {
                Some(Err(Answer::Closed))
            } else {
                result
            };
            let mut finished = None;
            let abandoned = all.change(id, |query| {
                query.time = query.time.saturating_sub(used);
                query.version = query.version.or(output.version);
                query.allowed = query.allowed.saturating_sub(taken);
                // Unless the app has released something meanwhile.
                query.stuck = stuck && query.releases == releases;
                if let Some(batch) = output.batch {
                    let bytes = batch.batch.get_array_memory_size();
                    query.allowed =
                        (query.allowed).saturating_sub(i64::try_from(bytes).unwrap_or(i64::MAX));
                    query.unread_bytes += bytes;
                    query.unread.push_back((batch, bytes));
                }
                if open.is_some() {
                    query.open = open;
                }
                query.task = task;
                query.state = State::Paused;
                if result.is_some() {
                    query.state = State::Over;
                    query.result = result;
                    finished = query.open.take();
                }
                query.changed.notify_all();
                query.abandoned && query.state == State::Over
            });
            let removed = (abandoned == Some(true)).then(|| all.remove(id));
            if let Some(result) = result {
                // Rows that nobody has read can be large, and a deadline has a lock of its own.
                drop(all);
                drop((finished, removed));
                call.end(result);
                all = lock(&self.all);
            }
        }
    }

    /// Ends a query that is open for too long.
    fn end_later(self: &Arc<Self>, id: u64) -> Deadline {
        let reader = Arc::downgrade(self);
        self.deadlines.at(Instant::now() + self.open_time, move || {
            if let Some(reader) = Weak::upgrade(&reader) {
                reader.cancel(id);
            }
        })
    }

    /// Compute the next batch. Returns the result if there is none, and the time used.
    fn compute(
        &self,
        call: &Call,
        task: &mut Task,
        time: Duration,
    ) -> (Option<Result<(), Answer>>, Duration) {
        let begin = Instant::now();
        let token = call.token.clone();
        let deadline = self.deadlines.at(begin + time, move || token.cancel());
        let polled = catch_unwind(AssertUnwindSafe(|| {
            #[cfg(test)]
            if let Some(hook) = &*lock(&self.hook) {
                hook(call.app.id, call.number);
            }
            task.as_mut().poll(&mut Context::from_waker(Waker::noop()))
        }));
        drop(deadline);
        let result = match polled {
            Ok(Poll::Pending) => None,
            Ok(Poll::Ready(result)) => Some(result),
            Err(panic) => {
                let text = (panic.downcast_ref::<&str>().copied())
                    .or_else(|| panic.downcast_ref::<String>().map(String::as_str));
                (call.app).write_text(&format!("panic in a query: {}", text.unwrap_or("?")));
                Some(Err(Answer::Internal))
            }
        };
        (result, begin.elapsed())
    }
}

/// There can be a panic in it, if there was one before.
fn discard(task: &mut Option<Task>) {
    let old = task.take();
    let _ = catch_unwind(AssertUnwindSafe(|| drop(old)));
}

/// Lets the thread go. The query goes on when a thread polls it again.
pub(crate) struct Pause(bool);

impl Pause {
    pub(crate) fn new() -> Self {
        Self(false)
    }
}

impl Future for Pause {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
        if std::mem::replace(&mut self.0, true) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

/// Why a query did not succeed.
enum Failure {
    /// It could not be prepared again.
    Preparing(fdb::Error),
    Running(fdb::Error),
    /// The app has already got a part of the result, and the rights have changed. The rest could
    /// not belong to it.
    Interrupted,
}

impl From<fdb::Error> for Failure {
    fn from(err: fdb::Error) -> Self {
        Failure::Running(err)
    }
}

/// The whole query. After a panic, its session is thrown away together with the task.
async fn run(call: Arc<Call>) -> Result<(), Answer> {
    let app = &call.app;
    let mut session = match app.reading_session() {
        Ok(session) => session,
        Err(err) => {
            app.write_text(&err.to_string());
            return Err(answer(&err));
        }
    };
    session.fdb.set_cancel_token(Some(call.token.clone()));
    let result = read(&call, &mut session).await;
    let result = result.map_err(|failure| {
        let (err, answer) = match failure {
            Failure::Preparing(err) => {
                let answer = answer_to_preparing_again(&err);
                (err, answer)
            }
            // The app has already got a part of the result.
            Failure::Running(err) if session.has_lost_index(&err) => {
                return ask_again(&call, &mut session);
            }
            Failure::Running(err) => {
                let answer = answer(&err);
                (err, answer)
            }
            Failure::Interrupted => return ask_again(&call, &mut session),
        };
        if !call.unwanted.load(Ordering::Relaxed) {
            app.write_log(&session, &err);
        }
        answer
    });
    session.fdb.set_cancel_token(None);
    // Without the session, fdb ends the transaction itself.
    if app.own.end_reading(&mut session.fdb).is_ok() {
        app.put_back(session);
    }
    result
}

async fn read(call: &Call, session: &mut UserSession) -> Result<(), Failure> {
    session.set_limits(&call.app.shared)?;
    let mut attempt = 0;
    loop {
        let mut rights = call.rights();
        let begun = {
            let last = attempt == REPEATS;
            let _unchanged = last.then(|| call.app.own.keep_rights());
            begin(call, session, last)
        };
        let begun = match begun {
            Ok(begun) => begun,
            Err(failure) => {
                let again = match &failure {
                    Failure::Preparing(err) | Failure::Running(err) => session.is_outdated(err),
                    Failure::Interrupted => false,
                };
                if !again || attempt == REPEATS {
                    return Err(failure);
                }
                attempt += 1;
                continue;
            }
        };
        let put = |batch, rights: &Option<Arc<Rights>>| {
            let mut output = lock(&call.output);
            (output.batch, output.rights) = (batch, rights.clone());
        };
        lock(&call.output).version = Some(begun.version);
        let (mut stream, mut next, mut more) = (begun.stream, begun.first, begun.more);
        while let Some(batch) = next {
            let mut parts = match call.what {
                What::Stream(_, most) => divide(batch, most),
                _ => vec![batch],
            };
            let last = parts.pop();
            for part in parts {
                put(Some(part), &rights);
                Pause::new().await;
            }
            put(last, &rights);
            if !more {
                break;
            }
            Pause::new().await;
            rights = call.rights();
            (next, more) = match next_and_more(&mut stream) {
                Ok(found) => found,
                Err(err) if is_outdated(&err) => {
                    call.app.forget(call.number, &begun.statement);
                    return Err(Failure::Interrupted);
                }
                Err(err) => return Err(err.into()),
            };
        }
        return Ok(());
    }
}

struct Begun<'a> {
    version: u64,
    statement: Arc<PreparedStatement>,
    stream: SqlBatchStream<'a>,
    first: Option<ExecBatch>,
    /// Whether another batch follows.
    more: bool,
}

/// The next batch, and whether another one follows it.
///
/// The query stays one batch ahead of the receiver, because a scan whose remaining rows do not match
/// only finds its end by reading on, see `scans_do_not_announce_their_last_batch` in `fdb_facts`. A
/// result whose final batch exhausts or exceeds the receiver's byte credit (`allowed <= 0`)
/// therefore still finishes immediately without extra credit, closes its read transaction, and
/// frees its open slot once the batch is popped. fdb keeps the batch that it has computed ahead,
/// and checks the rights again when it hands it out, so no extra rows arrive after revocation.
fn next_and_more(stream: &mut SqlBatchStream<'_>) -> fdb::Result<(Option<ExecBatch>, bool)> {
    let batch = stream.next_batch().transpose()?;
    let more = batch.is_some() && stream.look_ahead()?;
    Ok((batch, more))
}

/// Compute the first batch, and whether another one follows. Until then, everything can be repeated.
fn begin<'a>(
    call: &Call,
    session: &'a mut UserSession,
    prepare_again: bool,
) -> Result<Begun<'a>, Failure> {
    let own = &call.app.own;
    own.end_reading(&mut session.fdb)?;
    let statement = call.app.prepared(session, call.number, prepare_again);
    let statement = statement.map_err(Failure::Preparing)?;
    let version = own.start_reading(&mut session.fdb)?;
    let begun = (session.fdb)
        .execute_prepared_stream(&statement, &call.params)
        .and_then(|mut stream| {
            let (first, more) = next_and_more(&mut stream)?;
            Ok((stream, first, more))
        });
    // Behind `Withheld` can be an index that is gone. If it is something else, preparing the statement
    // once more does no harm.
    let unusable = |err: &fdb::Error| {
        is_outdated(err) || is_index_gone(err) || matches!(err, fdb::Error::Withheld)
    };
    if begun.as_ref().is_err_and(unusable) {
        call.app.forget(call.number, &statement);
    }
    let (stream, first, more) = begun?;
    Ok(Begun {
        version,
        statement,
        stream,
        first,
        more,
    })
}

/// The answer to a query that a change of rights has interrupted: `Busy` if the app can simply
/// ask again, and `Revoked` if it has lost a right that the query needs.
fn ask_again(call: &Call, session: &mut UserSession) -> Answer {
    let app = &call.app;
    let _unchanged = app.own.keep_rights();
    let prepared = (app.own.end_reading(&mut session.fdb))
        .and_then(|()| (session.fdb).prepare(&app.query(call.number).unwrap().sql));
    match prepared {
        Ok(_) => Answer::Busy,
        Err(err) => {
            app.write_log(session, &err);
            answer_to_preparing_again(&err)
        }
    }
}

/// Work for a live query. It goes on without the handle.
pub(crate) struct JobHandle {
    reader: Arc<Reader>,
    id: u64,
}

impl JobHandle {
    pub(crate) fn cancel(self) {
        self.reader.cancel_job(self.id);
    }
}

/// A query whose rows go to a [`Sink`]. Dropping it ends the query.
pub(crate) struct StreamHandle {
    reader: Arc<Reader>,
    id: u64,
}

impl StreamHandle {
    pub(crate) fn allow(&self, amount: u64) {
        self.reader.allow(self.id, amount);
    }

    /// The app has released something, so there may be room now.
    pub(crate) fn released(&self) {
        lock(&self.reader.all).change(self.id, |query| {
            query.releases += 1;
            query.stuck = false;
        });
        self.reader.work.notify_one();
    }

    pub(crate) fn is_over(&self) -> bool {
        !lock(&self.reader.all).queries.contains_key(&self.id)
    }
}

impl Drop for StreamHandle {
    fn drop(&mut self) {
        self.reader.abandon(self.id);
    }
}

/// The rows of a query, as a stream of batches. Dropping it ends the query.
pub struct QueryRows {
    reader: Arc<Reader>,
    id: u64,
    version: Option<u64>,
    over: bool,
}

impl QueryRows {
    /// The next batch, or `None` after the last one. Waits for it.
    ///
    /// If the app has not allowed enough bytes, that takes until the query is ended for being
    /// open too long.
    pub fn next_batch(&mut self) -> Option<Result<ExecBatch, Answer>> {
        if self.over {
            return None;
        }
        let mut all = lock(&self.reader.all);
        loop {
            let taken = all.change(self.id, |query| {
                self.version = query.version;
                let batch = query.unread.pop_front();
                if let Some((_, bytes)) = &batch {
                    query.unread_bytes -= bytes;
                }
                let result = if batch.is_none() { query.result } else { None };
                (batch, result, Arc::clone(&query.changed))
            });
            // Only this handle removes it.
            let (batch, result, changed) = taken?;
            if let Some((batch, _)) = batch {
                drop(all);
                // It may go on now, or another one of the app may begin.
                self.reader.work.notify_one();
                return Some(Ok(batch));
            }
            if let Some(result) = result {
                self.over = true;
                let removed = all.remove(self.id);
                drop(all);
                drop(removed);
                return result.err().map(Err);
            }
            all = changed.wait(all).unwrap_or_else(|err| err.into_inner());
        }
    }

    /// Allow so many bytes more. The query pauses when all are used up. The last batch can exceed
    /// them, and the excess is taken from what is allowed next.
    pub fn allow(&self, bytes: u64) {
        self.reader.allow(self.id, bytes);
    }

    /// The commit whose rows the query shows, and no later one. Known as soon as
    /// [`Self::next_batch`] has returned a batch or the end.
    pub fn version(&self) -> Option<u64> {
        self.version
    }
}

impl Drop for QueryRows {
    fn drop(&mut self) {
        if !self.over {
            self.reader.abandon(self.id);
        }
    }
}

#[cfg(test)]
impl Reader {
    /// How many queries of an app are open, and how many wait.
    pub(crate) fn states(&self, app: AppId) -> (usize, usize) {
        let all = lock(&self.all);
        let calls = all.apps.get(&app);
        calls.map_or((0, 0), |calls| (calls.open, calls.waiting.len()))
    }

    pub(crate) fn running(&self, app: AppId) -> usize {
        let all = lock(&self.all);
        all.apps.get(&app).map_or(0, |calls| calls.running)
    }

    pub(crate) fn paused(&self, app: AppId) -> usize {
        let all = lock(&self.all);
        let paused = (all.queries.values())
            .filter(|query| query.call.app.id == app && query.state == State::Paused);
        paused.count()
    }

    pub(crate) fn unread_bytes(&self) -> usize {
        lock(&self.all)
            .queries
            .values()
            .map(|query| query.unread_bytes)
            .sum()
    }

    pub(crate) fn is_empty(&self) -> bool {
        let all = lock(&self.all);
        all.queries.is_empty() && all.apps.is_empty() && all.running == 0
    }
}
