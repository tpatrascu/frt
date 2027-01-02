//! The one thread that writes rows.
//!
//! Everybody else only reads. So nothing can come between checking a batch and saving it, and two
//! writers never get in each other's way.

use std::collections::{BTreeMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use fdb::CancelToken;
use frt_sync::apply::{Problem, Reason, effect_without_unique};
use frt_sync::change::{Change, Op, Step};
use frt_sync::errors::{Error, Result as SyncResult};
use frt_sync::ordered::Computed;
use frt_sync::rows::Rows;
use frt_sync::schema::{IndexNo, TableNo};
use frt_sync::tx::{RowChange, Tx};
use frt_sync::value::{Key, Row, row_bytes};

use crate::answer::{Answer, answer, answer_to_preparing_again};
use crate::app::{Checker, Failure, Inner};
use crate::batch::{
    BatchStep, ChangeBatch, ChangedRow, Conflict, ConflictKind, CurrentRow, MAX_ROWS, Part,
    Previewed, Reject, RowStep, Submitted, Tell, Teller, column_name, first_space, rejected,
    translate,
};
use crate::follow::Follower;
use crate::grant::Rights;
use crate::housekeeping::Housekeeping;
use crate::limits::Rate;
use crate::own::{Known, Own, OwnTx, Role};
use crate::seen::{Seen, Unseen};
use crate::sync::Exchange;
use crate::turns::{Source, Turns};

/// Batches of an app that wait. The next one gets `Busy`.
const MAX_WAITING: usize = 32;
/// The size of the database is looked up again after at most so many written bytes.
const MAX_UNMEASURED_BYTES: u64 = 16 << 20;

/// Apps wait for a signature at most this long. The broker needs about one millisecond for it.
const SIGNING_TIME: Duration = Duration::from_millis(100);

/// How often a batch is saved again because somebody began to follow its table meanwhile.
const MAX_RACES: usize = 3;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct WriteLimits {
    pub(crate) batch_time: Duration,
    pub(crate) batch_row_bytes: usize,
    pub(crate) batch_rate: Rate,
    pub(crate) app_bytes: u64,
}

/// Dropping it without calling it tells whoever waits that it was not done.
type Job = Box<dyn FnOnce() + Send>;

struct Queues {
    waiting: BTreeMap<Source, VecDeque<Job>>,
    turns: Turns,
    /// Until then, no app may change anything: somebody signs a decision with the next number of
    /// this device, and each own change would take it.
    signing_until: Option<Instant>,
    closing: bool,
}

impl Queues {
    /// The next job. [`Turns::end`] must be called after it.
    fn next(&mut self) -> Option<(Source, Job)> {
        self.signing_until = self.signing_until.filter(|until| Instant::now() < *until);
        let is_signing = self.signing_until.is_some();
        let may = |source: &Source| !(is_signing && matches!(source, Source::App(_)));
        let source = (self.turns).next(self.waiting.keys().copied().filter(may))?;
        let jobs = self.waiting.get_mut(&source)?;
        let job = jobs.pop_front();
        if jobs.is_empty() {
            self.waiting.remove(&source);
        }
        job.map(|job| (source, job))
    }
}

/// What is known about the size of the database.
#[derive(Debug, Default)]
struct Room {
    /// So much can be written before looking again.
    unmeasured: u64,
}

pub(crate) struct Writer {
    own: Arc<Own>,
    limits: WriteLimits,
    housekeeping: Arc<Housekeeping>,
    queues: Mutex<Queues>,
    work: Condvar,
    room: Mutex<Room>,
    races: AtomicU64,
    retries: AtomicU64,
    follower: Arc<Follower>,
    sync: Arc<Exchange>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Writer {
    pub(crate) fn new(
        own: Arc<Own>,
        limits: WriteLimits,
        housekeeping: Arc<Housekeeping>,
        follower: Arc<Follower>,
        sync: Arc<Exchange>,
        on_reopen: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> std::io::Result<Arc<Self>> {
        let writer = Arc::new(Self {
            own,
            limits,
            housekeeping,
            queues: Mutex::new(Queues {
                waiting: BTreeMap::new(),
                turns: Turns::new(limits.batch_time),
                signing_until: None,
                closing: false,
            }),
            work: Condvar::new(),
            room: Mutex::default(),
            races: AtomicU64::default(),
            retries: AtomicU64::default(),
            follower,
            sync,
            thread: Mutex::new(None),
        });
        writer.own.attach_writer(&writer);
        let working = Arc::clone(&writer);
        let thread = std::thread::Builder::new()
            .name("frt-writer".into())
            .spawn(move || {
                working.work();
                // No queue, rights or session locks are held. The caller already has
                // the result of the last job, including a successful degraded commit.
                if working.own.must_reopen()
                    && let Some(signal) = on_reopen
                {
                    signal();
                }
            })?;
        *lock(&writer.thread) = Some(thread);
        Ok(writer)
    }

    pub(crate) fn races(&self) -> (u64, u64) {
        (
            self.races.load(Ordering::Relaxed),
            self.retries.load(Ordering::Relaxed),
        )
    }

    fn work(&self) {
        let mut queues = lock(&self.queues);
        while !queues.closing && !self.own.must_reopen() {
            let Some((source, job)) = queues.next() else {
                queues = match queues.signing_until {
                    Some(until) => {
                        let left = until.saturating_duration_since(Instant::now());
                        let waited = self.work.wait_timeout(queues, left);
                        waited.unwrap_or_else(|err| err.into_inner()).0
                    }
                    None => (self.work.wait(queues)).unwrap_or_else(|err| err.into_inner()),
                };
                continue;
            };
            drop(queues);
            let writes = source != Source::Housekeeping;
            if writes {
                self.housekeeping.write_begins();
            }
            let begin = Instant::now();
            // Whoever waits for the job learns of a panic because its answer never comes.
            let _ = catch_unwind(AssertUnwindSafe(job));
            let took = begin.elapsed();
            if writes {
                self.follower.committed();
                self.housekeeping.write_ended();
            }
            queues = lock(&self.queues);
            queues.turns.end(source, took);
        }
        let waiting = std::mem::take(&mut queues.waiting);
        drop(queues);
        drop(waiting);
    }

    /// Somebody gets the next number of this device to sign a decision with it. Only for the thread
    /// that writes, so that nothing comes in between.
    pub(crate) fn signing_begins(&self) {
        lock(&self.queues).signing_until = Some(Instant::now() + SIGNING_TIME);
    }

    pub(crate) fn signing_ends(&self) {
        lock(&self.queues).signing_until = None;
        self.work.notify_one();
    }

    /// Wake even an idle writer. Only the owner of the store may join the thread.
    pub(crate) fn stop(&self) {
        lock(&self.queues).closing = true;
        self.work.notify_all();
    }

    /// Finish the current job and end the thread. The others are dropped.
    pub(crate) fn close(&self) {
        self.stop();
        let thread = lock(&self.thread).take();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }

    /// The `job` is only made if there is room for it.
    fn add(&self, source: Source, limit: usize, job: impl FnOnce() -> Job) -> Result<(), Answer> {
        let mut queues = lock(&self.queues);
        if queues.closing || self.own.must_reopen() {
            return Err(Answer::Closed);
        }
        let jobs = queues.waiting.entry(source).or_default();
        if jobs.len() >= limit {
            return Err(Answer::Busy);
        }
        jobs.push_back(job());
        queues.turns.wait(source);
        drop(queues);
        self.work.notify_one();
        Ok(())
    }

    /// Do something of the store itself and wait for it. `None` if nothing can be written anymore.
    pub(crate) fn run<T: Send + 'static>(
        &self,
        source: Source,
        job: impl FnOnce(&Own) -> T + Send + 'static,
    ) -> Option<T> {
        self.start(source, job).ok()?.recv().ok()
    }

    pub(crate) fn start<T: Send + 'static>(
        &self,
        source: Source,
        job: impl FnOnce(&Own) -> T + Send + 'static,
    ) -> Result<Receiver<T>, Answer> {
        let (sender, receiver) = channel();
        let own = Arc::clone(&self.own);
        let job = Box::new(move || {
            if !own.must_reopen() {
                let _ = sender.send(job(&own));
            }
        });
        self.add(source, usize::MAX, || job)?;
        Ok(receiver)
    }

    pub(crate) fn submit(
        this: &Arc<Self>,
        app: &Arc<Inner>,
        (session, number): (u64, u64),
        batch: ChangeBatch,
        tell: Tell<Submitted>,
    ) -> Result<(), Answer> {
        if number == 0 {
            return Err(Answer::Invalid);
        }
        let save = move |this: &Self, call: &mut Call<'_>, batch: &ChangeBatch| {
            this.save(call, (session, number), batch)
        };
        Self::send(this, app, Source::App(app.id), batch, save, tell)
    }

    pub(crate) fn preview(
        this: &Arc<Self>,
        app: &Arc<Inner>,
        batch: ChangeBatch,
        tell: Tell<Previewed>,
    ) -> Result<(), Answer> {
        let look = |this: &Self, call: &mut Call<'_>, batch: &ChangeBatch| this.look(call, batch);
        Self::send(this, app, Source::Preview(app.id), batch, look, tell)
    }

    /// Let the thread do something with a batch, once it is the turn of `source`. Nobody is told if
    /// this fails.
    fn send<T: Outcome>(
        this: &Arc<Self>,
        app: &Arc<Inner>,
        source: Source,
        batch: ChangeBatch,
        work: impl Fn(&Self, &mut Call<'_>, &ChangeBatch) -> Result<T, Refusal> + Send + 'static,
        tell: Tell<T>,
    ) -> Result<(), Answer> {
        if this.own.must_reopen() {
            return Err(Answer::Closed);
        }
        if app.shared.is_removed() {
            return Err(Answer::Revoked);
        }
        app.check_params(&batch)?;
        if batch.is_too_large() {
            tell(Ok(T::rejected(Reject::TooLarge)));
            return Ok(());
        }
        if !app.shared.takes_change(this.limits.batch_rate) {
            return Err(Answer::Busy);
        }
        let writer = Arc::clone(this);
        let app = Arc::clone(app);
        let job = move |teller: Teller<T>| {
            let answer = catch_unwind(AssertUnwindSafe(|| {
                writer.answer(&app, |call| work(&writer, call, &batch))
            }));
            let answer = answer.unwrap_or_else(|panic| {
                let text = (panic.downcast_ref::<&str>().copied())
                    .or_else(|| panic.downcast_ref::<String>().map(String::as_str));
                let reason = format!("panic in a batch: {}", text.unwrap_or("?"));
                let answer = if writer.own.is_doubtful() {
                    writer.own.request_reopen(reason.clone());
                    Answer::Closed
                } else {
                    Answer::Internal
                };
                app.write_text(&reason);
                Err(answer)
            });
            teller.tell(answer);
        };
        this.add(source, MAX_WAITING, || {
            let teller = Teller::new(tell);
            Box::new(move || job(teller))
        })
    }

    fn answer<T: Outcome>(
        &self,
        app: &Inner,
        work: impl FnOnce(&mut Call<'_>) -> Result<T, Refusal>,
    ) -> Result<T, Answer> {
        if self.own.must_reopen() {
            return Err(Answer::Closed);
        }
        // Until the batch is saved, the rights cannot change. Roles only change on this thread.
        let all_rights = self.own.keep_rights();
        let rights = all_rights.get(&app.id).filter(|_| !app.shared.is_removed());
        let rights = rights.ok_or(Answer::Revoked)?;
        // Not put back after a panic.
        let checker = match lock(&app.checker).take() {
            Some(checker) => Ok(checker),
            None => Checker::new(app, rights),
        };
        let mut checker = checker.map_err(|err| {
            app.write_text(&err.to_string());
            answer(&err)
        })?;
        checker.set_rights(&self.own, rights);
        let token = CancelToken::new();
        checker.session.fdb.set_cancel_token(Some(token.clone()));
        let timer = token.clone();
        let end = Instant::now() + self.limits.batch_time;
        let deadline = (app.deadlines()).at(end, move || timer.cancel());
        let result = checker
            .session
            .set_limits(&app.shared)
            .map_err(Refusal::from);
        let result = result.and_then(|()| {
            work(&mut Call {
                app,
                rights,
                checker: &mut checker,
                token: &token,
            })
        });
        drop(deadline);
        checker.session.fdb.set_cancel_token(None);
        let result = match result {
            Ok(done) => Ok(done),
            Err(Refusal::Conflict(conflict)) => Ok(T::conflict(conflict)),
            Err(Refusal::Rejected(reject)) => Ok(T::rejected(reject)),
            Err(Refusal::Closed) => Err(Answer::Closed),
            Err(Refusal::Busy) => Err(Answer::Busy),
            Err(Refusal::App(err, original)) => {
                let report = || match &original {
                    Some(cause) => app.log_error(&err, Some(cause)),
                    None => app.write_log(&checker.session, &err),
                };
                match answer(&err) {
                    Answer::Denied => {
                        report();
                        Ok(T::rejected(Reject::Denied))
                    }
                    Answer::Timeout => Ok(T::rejected(Reject::Timeout)),
                    Answer::TooLarge => Ok(T::rejected(Reject::TooLarge)),
                    other => {
                        report();
                        if matches!(err, fdb::Error::DatabaseFull { .. }) {
                            self.housekeeping.needs_room();
                            Ok(T::rejected(Reject::Full))
                        } else {
                            Err(other)
                        }
                    }
                }
            }
            Err(Refusal::Lost(text)) => {
                app.write_text(&text);
                Err(Answer::Revoked)
            }
            Err(Refusal::Preparing(err)) => match answer_to_preparing_again(&err) {
                Answer::Timeout => Ok(T::rejected(Reject::Timeout)),
                Answer::TooLarge => Ok(T::rejected(Reject::TooLarge)),
                other => {
                    app.write_log(&checker.session, &err);
                    Err(other)
                }
            },
            Err(Refusal::Store(Error::Stop(_))) => Ok(T::rejected(Reject::SpaceStopped)),
            Err(Refusal::Store(Error::Stopped)) => Ok(T::rejected(Reject::Timeout)),
            Err(Refusal::Store(err)) => {
                let closed = self.own.write_failed(&err);
                app.write_text(&err.to_string());
                if closed {
                    Err(Answer::Closed)
                } else if matches!(err, Error::Full(_)) {
                    self.housekeeping.needs_room();
                    Ok(T::rejected(Reject::Full))
                } else {
                    Err(Answer::Internal)
                }
            }
        };
        *lock(&app.checker) = Some(checker);
        result
    }

    /// Everything from the first look at the database to the commit.
    fn save(
        &self,
        call: &mut Call<'_>,
        (session, number): (u64, u64),
        batch: &ChangeBatch,
    ) -> Result<Submitted, Refusal> {
        let app = call.app.id;
        // Comes first, because everything else may have changed since the batch was saved. No row can
        // change afterwards, so another transaction can continue.
        let saved = self.own.begin(0).saved(app, session)?;
        match saved.unwrap_or_default().knows(number) {
            Known::Saved(change) => {
                return Ok(Submitted::Committed {
                    version: self.own.version(),
                    change: Some(change),
                });
            }
            Known::Forgotten => return Err(Reject::Forgotten.into()),
            Known::NotSaved => {}
        }
        for left in (0..=MAX_RACES).rev() {
            let Some(mut ready) = self.work_out(call, batch)? else {
                break;
            };
            let space = ready.tx.member.space;
            if (self.sync).has_lost_entries(space, ready.tx.all())? {
                return Err(Refusal::Busy);
            }
            ready.tx.sign(&mut ready.computed)?;
            let (computed, used) = (&ready.computed, ready.used_bytes);
            // Long rows that are hidden from the app take their time only here.
            let saved = (ready.tx).save(computed, app, (session, number), used, call.token);
            match saved {
                Err(Error::Raced) => {
                    self.races.fetch_add(1, Ordering::Relaxed);
                    if left == 0 {
                        return Err(Error::Raced.into());
                    }
                    self.retries.fetch_add(1, Ordering::Relaxed);
                }
                saved => {
                    let (version, change) = (saved?, ready.computed.number());
                    self.sync.saved(space, change);
                    return Ok(Submitted::Committed {
                        version,
                        change: Some(change),
                    });
                }
            }
        }
        // The number is not remembered. If the batch comes again, it is as if it had arrived only
        // then.
        Ok(Submitted::Committed {
            version: self.own.version(),
            change: None,
        })
    }

    fn look(&self, call: &mut Call<'_>, batch: &ChangeBatch) -> Result<Previewed, Refusal> {
        let Some(ready) = self.work_out(call, batch)? else {
            return Ok(Previewed::Changes(Vec::new()));
        };
        let tables = self.own.schema().tables();
        let changes = ready.computed.effect.into_iter().map(|change| {
            let visible = |row: Option<Row>| row.map(|row| call.rights.visible(change.table, &row));
            ChangedRow {
                table: (tables.table(change.table))
                    .map_or(String::new(), |table| table.name.clone()),
                key: change.key,
                old: visible(change.old),
                new: visible(change.new),
            }
        });
        Ok(Previewed::Changes(changes.collect()))
    }

    /// Everything that comes before saving a batch. `None` if its statements have found nothing to
    /// change.
    fn work_out(
        &self,
        call: &mut Call<'_>,
        batch: &ChangeBatch,
    ) -> Result<Option<Ready<'_>>, Refusal> {
        let mut steps: Vec<RowStep> = Vec::with_capacity(batch.steps.len());
        // The place in the batch that each of them comes from.
        let mut origins = Vec::with_capacity(batch.steps.len());
        for (number, step) in batch.steps.iter().enumerate() {
            match step {
                BatchStep::Row(step) => steps.push(step.clone()),
                BatchStep::Sql { statement, params } => {
                    // The statement must see what the earlier steps have done.
                    let before = if steps.is_empty() {
                        Vec::new()
                    } else {
                        let ready = self.apply(call, &steps, Part::BeforeSql);
                        ready
                            .map_err(|err| err.count_from(&origins))?
                            .computed
                            .effect
                    };
                    let (app, token) = (call.app, call.token);
                    let found = (call.checker).compute(app, *statement, params, &before, token);
                    // A fatal apply or rollback takes precedence over a simultaneous timeout.
                    if self.own.must_reopen() {
                        return Err(Refusal::Closed);
                    }
                    if token.is_cancelled() {
                        return Err(Reject::Timeout.into());
                    }
                    steps.extend(found?);
                    if steps.len() > MAX_ROWS {
                        return Err(Reject::TooLarge.into());
                    }
                }
            }
            origins.resize(steps.len(), number);
        }
        if steps.is_empty() && !batch.steps.is_empty() {
            return Ok(None);
        }
        let ready = self.apply(call, &steps, Part::Whole);
        let mut ready = ready.map_err(|err| err.count_from(&origins))?;

        let used = ready.tx.used_bytes(call.app.id)?;
        let effect = &ready.computed.effect;
        let (more, less) = sizes(&ready.change, effect, |table, row| {
            row_bytes(&call.rights.visible(table, row))
        });
        ready.used_bytes = used.saturating_add(more).saturating_sub(less);
        // An app that is full must still be able to make room.
        if !steps.iter().all(|step| step.op == Op::Delete) {
            if ready.used_bytes > self.limits.app_bytes && more > less {
                return Err(Reject::Full.into());
            }
            let (written, _) = sizes(&ready.change, effect, |_, row| row_bytes(row));
            if !self.has_room(written) {
                self.housekeeping.needs_room();
                return Err(Reject::Full.into());
            }
        }
        Ok(Some(ready))
    }

    /// What these steps do, if the app and the person may do it.
    fn apply(
        &self,
        call: &mut Call<'_>,
        steps: &[RowStep],
        part: Part,
    ) -> Result<Ready<'_>, Refusal> {
        let (app, rights) = (call.app, call.rights);
        let change = translate(steps, part, self.own.schema(), rights)?;
        let tx = self.own.begin(first_space(steps).unwrap_or(0));
        if tx.role()?.is_none_or(|role| role < Role::Writer) {
            return Err(Reject::Denied.into());
        }
        let seen = Seen::new(tx.all(), app, call.checker, call.token);
        let computed =
            match (tx.member.compute(&seen, &change)).map_err(|err| failed(&seen, err))? {
                Ok(computed) => computed,
                Err(reason) => return Err(refused(app, rights, &seen, &change, reason)?),
            };
        let effect = &computed.effect;
        let (new, old) = row_sizes(effect, |table, row| row_bytes(&rights.visible(table, row)));
        // One row can always be changed, also if it is longer.
        if effect.len() > 1 && new + old > self.limits.batch_row_bytes as u64 {
            return Err(Reject::TooLarge.into());
        }
        let checked = seen.checker().check(app, effect);
        if let Err(err) = checked {
            if is_conflict(&err) {
                return Err(hidden_conflict(app, rights, &seen, &change, effect)?);
            }
            return Err(err.into());
        }
        if call.token.is_cancelled() {
            return Err(Reject::Timeout.into());
        }
        Ok(Ready {
            tx,
            change,
            computed,
            used_bytes: 0,
        })
    }

    /// Whether an app may still write so many bytes. The rest of the database is for changes from
    /// other devices.
    fn has_room(&self, bytes: u64) -> bool {
        let mut room = lock(&self.room);
        // The log has each row a second time.
        let bytes = bytes.saturating_mul(2);
        if let Some(rest) = room.unmeasured.checked_sub(bytes) {
            room.unmeasured = rest;
            return true;
        }
        let (used, writable) = self.own.size();
        let Some(writable) = writable else {
            room.unmeasured = MAX_UNMEASURED_BYTES;
            return true;
        };
        let left = for_apps(writable).saturating_sub(used);
        room.unmeasured = (left / 4).min(MAX_UNMEASURED_BYTES);
        left > bytes
    }

    #[cfg(test)]
    pub(crate) fn waiting(&self) -> usize {
        lock(&self.queues).waiting.values().map(VecDeque::len).sum()
    }
}

/// How much apps can fill of what fdb lets anybody write. The rest is for other devices.
fn for_apps(writable: u64) -> u64 {
    writable / 10 * 9
}

/// The bytes that a change adds and removes. The change itself stays in the outbox or the log.
///
/// For the limit of an app, `bytes` counts only what the app sees of a row. Otherwise it could find
/// out how long a hidden value was, by deleting the row and trying how much it can add then.
fn sizes(
    change: &Change,
    effect: &[RowChange],
    bytes: impl Fn(TableNo, &Row) -> usize,
) -> (u64, u64) {
    let (new, old) = row_sizes(effect, bytes);
    (change.encoded_len() as u64 + new, old)
}

/// The bytes of all rows after a change and before it.
fn row_sizes(effect: &[RowChange], bytes: impl Fn(TableNo, &Row) -> usize) -> (u64, u64) {
    let (mut new, mut old) = (0, 0);
    for change in effect {
        let bytes =
            |row: &Option<Row>| row.as_ref().map_or(0, |row| bytes(change.table, row)) as u64;
        new += bytes(&change.new);
        old += bytes(&change.old);
    }
    (new, old)
}

/// What every step of the work on a batch needs.
struct Call<'a> {
    app: &'a Inner,
    rights: &'a Rights,
    checker: &'a mut Checker,
    token: &'a CancelToken,
}

/// A batch that only has to be written.
struct Ready<'a> {
    tx: OwnTx<'a>,
    change: Change,
    computed: Computed,
    /// By the app, afterwards.
    used_bytes: u64,
}

/// The answer to a batch.
trait Outcome: Send + 'static {
    fn conflict(conflict: Conflict) -> Self;
    fn rejected(reject: Reject) -> Self;
}

impl Outcome for Submitted {
    fn conflict(conflict: Conflict) -> Self {
        Submitted::Conflict(conflict)
    }

    fn rejected(reject: Reject) -> Self {
        Submitted::Rejected(reject)
    }
}

impl Outcome for Previewed {
    fn conflict(conflict: Conflict) -> Self {
        Previewed::Conflict(conflict)
    }

    fn rejected(reject: Reject) -> Self {
        Previewed::Rejected(reject)
    }
}

/// Why a batch is not saved.
enum Refusal {
    Closed,
    /// This device is the home and first has to learn again what it has decided before.
    Busy,
    Conflict(Conflict),
    Rejected(Reject),
    /// The app no longer has the rights for a statement. The text says which, for the log.
    Lost(String),
    /// fdb has refused a statement that it accepted when the app was opened.
    Preparing(fdb::Error),
    /// fdb has refused something in the session of the app.
    App(fdb::Error, Option<Arc<fdb::Error>>),
    Store(Error),
}

impl Refusal {
    /// Replace the numbers of steps by key with those of the steps in the batch.
    fn count_from(mut self, origins: &[usize]) -> Self {
        match &mut self {
            Refusal::Conflict(conflict) => conflict.kind.count_from(origins),
            Refusal::Rejected(reject) => reject.count_from(origins),
            _ => {}
        }
        self
    }
}

impl From<Failure> for Refusal {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Revoked(reason) => Refusal::Lost(reason),
            Failure::Preparing(err) => Refusal::Preparing(err),
            Failure::Running(err) => Refusal::App(err, None),
            Failure::Private(err, cause) => Refusal::App(err, Some(cause)),
            Failure::TooLarge => Reject::TooLarge.into(),
        }
    }
}

impl From<Reject> for Refusal {
    fn from(reject: Reject) -> Self {
        Refusal::Rejected(reject)
    }
}

impl From<fdb::Error> for Refusal {
    fn from(err: fdb::Error) -> Self {
        Refusal::App(err, None)
    }
}

impl From<Error> for Refusal {
    fn from(err: Error) -> Self {
        Refusal::Store(err)
    }
}

/// An error of the rules while they were working on the rows that the app sees.
fn failed<T: Tx>(seen: &Seen<T>, err: Error) -> Refusal {
    match seen.take_failure() {
        Some(Unseen::Timeout) => Reject::Timeout.into(),
        Some(Unseen::Fdb(err)) => err.into(),
        None => err.into(),
    }
}

fn is_conflict(err: &fdb::Error) -> bool {
    matches!(
        err,
        fdb::Error::IngestConflict { .. } | fdb::Error::UniqueViolation { .. }
    )
}

/// The answer if a change does not apply to the rows that the app sees.
fn refused<T: Tx>(
    app: &Inner,
    rights: &Rights,
    seen: &Seen<T>,
    change: &Change,
    reason: Reason,
) -> Result<Refusal, Refusal> {
    let tables = app.own.schema().tables();
    let failed = |err| failed(seen, err);
    let (step_no, problem) = match reason {
        Reason::Step { step, problem } => (step, problem),
        Reason::RowsTooLarge { .. } => return Ok(Reject::TooLarge.into()),
        Reason::OtherSpace { step } => return Ok(Reject::OtherSpace { step }.into()),
        Reason::NotAllowed => return Ok(Reject::Denied.into()),
        Reason::UniqueTaken(index) => {
            // Whether a value is taken can depend on columns that the app does not see. So it
            // learns this only if it could make the change otherwise.
            let mut rows = Rows::new(tables, seen);
            let effect = effect_without_unique(&mut rows, change).map_err(failed)?;
            let Ok(effect) = effect else {
                return Err(Error::Bug("a change applies and does not apply".into()).into());
            };
            let checked = seen.checker().check(app, &effect);
            // Two rows of the change can also have the same values.
            if let Err(err) = checked
                && !is_conflict(&err)
                && !matches!(err, fdb::Error::IngestRejected { .. })
            {
                return Err(err.into());
            }
            let owner = other_owner(app, seen, &effect, index).map_err(failed)?;
            return Ok(taken(app, rights, seen, index, owner)
                .map_err(failed)?
                .into());
        }
    };
    let step = &change.steps()[step_no];
    let table = tables.table(step.table);
    let table = table.ok_or_else(|| Error::Bug("a change of an unknown table".into()))?;
    let kind = match problem {
        Problem::RowMissing => ConflictKind::Missing { step: step_no },
        Problem::RowExists => ConflictKind::Exists { step: step_no },
        Problem::NotExpected(no) => ConflictKind::NotExpected {
            step: step_no,
            column: column_name(table, no).into(),
        },
        other => {
            let reject = rejected(step_no, table, other);
            return Ok(reject.unwrap_or(Reject::WrongForm { step: step_no }).into());
        }
    };
    let rows = vec![current(app, seen, step.table, &step.key).map_err(failed)?];
    Ok(Conflict { kind, rows }.into())
}

impl From<Conflict> for Refusal {
    fn from(conflict: Conflict) -> Self {
        Refusal::Conflict(conflict)
    }
}

/// The answer if a change applies to what the app sees and it may make it, but a hidden row is in
/// the way. The app has to learn that, but nothing about the row.
fn hidden_conflict<T: Tx>(
    app: &Inner,
    rights: &Rights,
    seen: &Seen<T>,
    change: &Change,
    effect: &[RowChange],
) -> Result<Refusal, Refusal> {
    let failed = |err| failed(seen, err);
    for row in effect {
        if row.old.is_none()
            && seen
                .all()
                .get(row.table, &row.key)
                .map_err(failed)?
                .is_some()
        {
            let is_it = |step: &Step| step.table == row.table && step.key == row.key;
            let step = change.steps().iter().position(is_it).unwrap_or(0);
            let kind = ConflictKind::Exists { step };
            let rows = vec![current(app, seen, row.table, &row.key).map_err(failed)?];
            return Ok(Conflict { kind, rows }.into());
        }
    }
    for (index, _) in app.own.schema().tables().unique() {
        if other_owner(app, seen, effect, index)
            .map_err(failed)?
            .is_some()
        {
            return Ok(taken(app, rights, seen, index, None)
                .map_err(failed)?
                .into());
        }
    }
    Err(Error::Bug("fdb has found a conflict where there is none".into()).into())
}

/// The row outside of the change that has the values of a new row in a unique index, also if it is
/// hidden.
fn other_owner<T: Tx>(
    app: &Inner,
    seen: &Seen<T>,
    effect: &[RowChange],
    no: IndexNo,
) -> SyncResult<Option<(TableNo, Key)>> {
    let Some(index) = app.own.schema().tables().index(no) else {
        return Ok(None);
    };
    let changed =
        |key: &Key| (effect.iter()).any(|change| change.table == index.table && change.key == *key);
    for change in effect.iter().filter(|change| change.table == index.table) {
        if let Some(values) = change.new.as_ref().and_then(|new| index.values_of(new))
            && let Some(owner) = seen.all().unique_owner(no, &values)?
            && !changed(&owner)
        {
            return Ok(Some((index.table, owner)));
        }
    }
    Ok(None)
}

fn taken<T: Tx>(
    app: &Inner,
    rights: &Rights,
    seen: &Seen<T>,
    no: IndexNo,
    owner: Option<(TableNo, Key)>,
) -> SyncResult<Conflict> {
    let tables = app.own.schema().tables();
    let mut columns = Vec::new();
    if let Some(index) = tables.index(no)
        && let (Some(table), Some(allowed)) = (tables.table(index.table), rights.table(index.table))
    {
        let read = index.columns.iter().filter(|no| allowed.read.contains(no));
        columns.extend(read.map(|no| column_name(table, *no).to_owned()));
    }
    let mut rows = Vec::new();
    // The owner can be hidden here too, and then not even its key may be named.
    if let Some((table, key)) = owner
        && seen.visible(table, &key)?.is_some()
    {
        rows.push(current(app, seen, table, &key)?);
    }
    let kind = ConflictKind::Taken { columns };
    Ok(Conflict { kind, rows })
}

/// A row that the batch has named, or that the app may see.
fn current<T: Tx>(app: &Inner, seen: &Seen<T>, no: TableNo, key: &Key) -> SyncResult<CurrentRow> {
    let table = app.own.schema().tables().table(no);
    Ok(CurrentRow {
        table: table.map_or(String::new(), |table| table.name.clone()),
        key: key.clone(),
        row: seen.visible(no, key)?,
    })
}
