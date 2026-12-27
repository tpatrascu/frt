//! The one thread that reads changes for all live queries.
//!
//! After each commit, it merges what has changed for the queries of each app. It owns everything
//! that it works with, and others only leave it messages. So nobody who writes ever waits for it.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use arrow_schema::SchemaRef;
use fdb::ExecBatch;

use crate::answer::{Answer, answer};
use crate::app::Inner;
use crate::bundle::{Bundle, Change, LiveId, Part};
use crate::inbox::{Ended, Inbox, Reply, Taker, Wake};
use crate::live::LiveKey;
use crate::own::Own;
use crate::reader::{JobHandle, MAX_JOBS, Reader};
use crate::source::{Changes, Done, Snapshot, drop_view, load_view, open_view};
use crate::waiting::{Waiting, Weighted, batch_of};

/// After reading so many changed rows of an app, it is the turn of the next one.
const ROWS_PER_TURN: usize = 4096;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

pub(crate) struct Follower {
    own: Arc<Own>,
    reader: Arc<Reader>,
    wake: Arc<Wake>,
    /// Groups that the thread does not know yet. `None` once it has ended.
    new: Mutex<Option<Vec<Following>>>,
    /// How many there are. Without any, nobody has to wake the thread.
    count: AtomicUsize,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Follower {
    pub(crate) fn start(own: Arc<Own>, reader: Arc<Reader>) -> std::io::Result<Arc<Self>> {
        let follower = Arc::new(Self {
            own,
            reader,
            wake: Arc::default(),
            new: Mutex::new(Some(Vec::new())),
            count: AtomicUsize::new(0),
            thread: Mutex::new(None),
        });
        let working = Arc::clone(&follower);
        let thread = std::thread::Builder::new()
            .name("frt-follower".into())
            .spawn(move || working.work())?;
        // Before anybody else has the follower, so that no wake-up can miss the thread.
        follower.wake.belongs_to(thread.thread().clone());
        *lock(&follower.thread) = Some(thread);
        Ok(follower)
    }

    pub(crate) fn wake(&self) -> &Arc<Wake> {
        &self.wake
    }

    /// Something was committed. Never waits.
    pub(crate) fn committed(&self) {
        if self.count.load(Ordering::Acquire) > 0 {
            self.wake.wake();
        }
    }

    pub(crate) fn add(
        &self,
        app: &Arc<Inner>,
        inbox: &Arc<Inbox>,
        on_changed: Box<dyn Fn() + Send>,
    ) -> Result<(), Answer> {
        let group = Following {
            app: Arc::clone(app),
            reader: Arc::clone(&self.reader),
            inbox: Arc::clone(inbox),
            on_changed,
            told: false,
            version: self.own.version(),
            goal: None,
            lives: BTreeMap::new(),
            sources: BTreeMap::new(),
            next: 0,
            jobs: BTreeMap::new(),
            unused: Vec::new(),
            take: None,
            closed: false,
        };
        let mut new = lock(&self.new);
        new.as_mut().ok_or(Answer::Closed)?.push(group);
        self.count.fetch_add(1, Ordering::AcqRel);
        drop(new);
        self.wake.wake();
        Ok(())
    }

    /// End the thread. All groups answer `Closed` then.
    pub(crate) fn close(&self) {
        self.wake.close();
        let thread = lock(&self.thread).take();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }

    fn work(&self) {
        let mut groups: Vec<Following> = Vec::new();
        let mut unfinished = false;
        loop {
            if !unfinished {
                self.wake.sleep();
            }
            // First, so that nothing that comes from now on is missed.
            let (woken, closed) = self.wake.take();
            if closed {
                break;
            }
            groups.extend(
                (lock(&self.new).as_mut())
                    .into_iter()
                    .flat_map(std::mem::take),
            );
            unfinished = false;
            for group in &mut groups {
                // After a panic, only this app has lost its queries.
                let step = catch_unwind(AssertUnwindSafe(|| group.step(&self.own, woken)));
                match step {
                    Ok(finished) => unfinished |= !finished,
                    Err(_) => {
                        group.fail();
                        // Its views are still to be dropped.
                        unfinished = true;
                    }
                }
            }
            let before = groups.len();
            groups.retain(|group| !group.is_over());
            self.count
                .fetch_sub(before - groups.len(), Ordering::AcqRel);
        }
        groups.extend(lock(&self.new).take().unwrap_or_default());
        for group in groups {
            group.inbox.end();
            if let Some(take) = group.take {
                take(Err(Answer::Closed));
            }
        }
    }
}

/// A live query.
#[derive(Default)]
struct Live {
    /// What the app has.
    now: Option<Now>,
    /// Replaces `now` when the app takes it. Until then, `now` stays up to date: if the app wants
    /// other values again, it never gets these rows, and could not tell them from the later ones.
    next: Option<Next>,
    /// The app does not know yet that it is over.
    ended: Option<Answer>,
}

struct Now {
    source: u64,
    /// Later changes count.
    from: u64,
    schema: SchemaRef,
    /// Changes since the last bundle, or since the snapshot.
    waiting: Waiting,
}

struct Next {
    key: Arc<LiveKey>,
    /// Not there before it is the turn of this query.
    source: Option<u64>,
    /// Reads the rows of a source that was already there.
    job: Option<u64>,
    /// What has changed since the job was started, because nobody knows yet when it reads.
    changes: Vec<(u64, Weighted)>,
    /// Its rows, once they are there, and what follows them.
    ready: Option<(Vec<ExecBatch>, Now)>,
}

impl Now {
    fn add(&mut self, commit: u64, rows: &Weighted) {
        if commit > self.from {
            for (row, weight) in rows {
                self.waiting.add(row, *weight);
            }
        }
    }
}

impl Live {
    fn uses(&self, source: u64) -> bool {
        self.now.as_ref().is_some_and(|now| now.source == source)
            || (self.next.as_ref()).is_some_and(|next| next.source == Some(source))
    }

    fn has_news(&self) -> bool {
        self.ended.is_some()
            || (self.next.as_ref()).is_some_and(|next| next.ready.is_some())
            || (self.now.as_ref()).is_some_and(|now| !now.waiting.is_empty())
    }

    /// The new rows are there.
    fn loaded(&mut self, source: u64, snapshot: Snapshot) {
        let Some(next) = &mut self.next else {
            return;
        };
        let mut now = Now {
            source,
            from: snapshot.at,
            schema: snapshot.schema,
            waiting: Waiting::default(),
        };
        for (commit, rows) in std::mem::take(&mut next.changes) {
            now.add(commit, &rows);
        }
        next.job = None;
        next.ready = Some((snapshot.rows, now));
    }
}

struct Source {
    key: Arc<LiveKey>,
    /// The name of the view and its changes, once it is there.
    view: Option<(String, Changes)>,
}

/// What a job does.
#[derive(PartialEq, Eq)]
enum What {
    Open(u64),
    Load(LiveId),
    Drop,
    /// Nobody needs it anymore.
    Unwanted,
}

/// The live queries of one app.
struct Following {
    app: Arc<Inner>,
    reader: Arc<Reader>,
    inbox: Arc<Inbox>,
    on_changed: Box<dyn Fn() + Send>,
    /// The app knows that there is something to take.
    told: bool,
    /// All queries have everything up to this commit.
    version: u64,
    /// The commit up to which the queries are being brought.
    goal: Option<u64>,
    lives: BTreeMap<LiveId, Live>,
    sources: BTreeMap<u64, Source>,
    /// For sources and jobs.
    next: u64,
    jobs: BTreeMap<u64, (What, Option<JobHandle>)>,
    /// Views that must be dropped.
    unused: Vec<String>,
    take: Option<Taker>,
    closed: bool,
}

impl Following {
    /// After a panic, the group is over. The next step ends its queries, as if the app had closed
    /// it. If there is a panic in that as well, nothing more is tried, so this happens at most twice.
    fn fail(&mut self) {
        let takes = [self.take.take(), self.inbox.fail()];
        let tell = !std::mem::replace(&mut self.told, true) && !self.closed;
        if self.closed {
            self.jobs.clear();
            self.unused.clear();
            self.inbox.end();
        }
        // They come from others, so there can be a panic in them too.
        let _ = catch_unwind(AssertUnwindSafe(|| {
            for take in takes.into_iter().flatten() {
                take(Err(Answer::Internal));
            }
        }));
        let _ = catch_unwind(AssertUnwindSafe(|| {
            if tell {
                (self.on_changed)();
            }
        }));
        let _ = catch_unwind(AssertUnwindSafe(|| {
            self.app.write_text("panic while following changes");
        }));
    }

    /// Do what there is to do. Returns whether that was everything.
    fn step(&mut self, own: &Own, woken: bool) -> bool {
        let mut news = self.inbox.news();
        let is_new = woken || !news.is_empty();
        // Before anything else, so that it gets an answer also after a panic.
        if let Some(take) = news.take.take() {
            self.take = Some(take);
        }
        if is_new {
            // Whoever takes a bundle must get what was committed before. A message can also be there
            // already while its wake-up is still to come.
            self.goal = Some(own.version());
        }
        for ended in news.ended {
            self.job_ended(ended);
        }
        for (live, key) in news.wishes {
            self.wish(live, key);
        }
        if news.closed && !self.closed {
            self.closed = true;
            if let Some(take) = self.take.take() {
                take(Err(Answer::Closed));
            }
            // Its views are still to be dropped, and what the jobs bring.
            self.end_all(Answer::Closed);
            self.lives.clear();
        }
        let finished = self.follow();
        if finished {
            self.answer();
        }
        self.start_jobs();
        self.tell();
        finished
    }

    fn is_over(&self) -> bool {
        self.closed && self.jobs.is_empty() && self.unused.is_empty()
    }

    fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// The key that a query should have now, or `None` if it should go.
    fn wish(&mut self, live: LiveId, key: Option<Arc<LiveKey>>) {
        match key {
            Some(key) => {
                let query = self.lives.entry(live).or_default();
                // One that is over stays so. The app learns it from the next bundle.
                if query.ended.is_some() {
                    return;
                }
                let before = query.next.replace(Next {
                    key,
                    source: None,
                    job: None,
                    changes: Vec::new(),
                    ready: None,
                });
                self.release(before.and_then(|next| next.job), None);
            }
            None => {
                let Some(query) = self.lives.remove(&live) else {
                    return;
                };
                self.release(query.next.and_then(|next| next.job), None);
            }
        }
    }

    /// End a job that nobody needs anymore, and all sources without a query. A source that has
    /// `failed` goes as well.
    fn release(&mut self, job: Option<u64>, failed: Option<u64>) {
        if let Some(job) = job {
            self.cancel(job);
        }
        let unused =
            |no: u64| failed == Some(no) || !self.lives.values().any(|query| query.uses(no));
        let gone: Vec<_> = self
            .sources
            .keys()
            .copied()
            .filter(|no| unused(*no))
            .collect();
        for no in gone {
            match self.sources.remove(&no).and_then(|source| source.view) {
                Some((name, _)) => self.unused.push(name),
                None => {
                    let mut jobs = self.jobs.iter();
                    let job = jobs.find(|(_, (what, _))| *what == What::Open(no));
                    if let Some(job) = job.map(|(job, _)| *job) {
                        self.cancel(job);
                    }
                }
            }
        }
    }

    fn cancel(&mut self, job: u64) {
        if let Some((what, handle)) = self.jobs.get_mut(&job) {
            *what = What::Unwanted;
            if let Some(handle) = handle.take() {
                handle.cancel();
            }
        }
    }

    /// Everything that uses this source is over.
    fn source_failed(&mut self, source: u64, answer: Answer) {
        let mut jobs = Vec::new();
        for query in self.lives.values_mut() {
            if query.uses(source) {
                jobs.extend(query.next.take().and_then(|next| next.job));
                query.now = None;
                query.ended = Some(answer);
            }
        }
        jobs.into_iter().for_each(|job| self.cancel(job));
        self.release(None, Some(source));
    }

    fn end_all(&mut self, answer: Answer) {
        for query in self.lives.values_mut() {
            *query = Live {
                ended: Some(answer),
                ..Live::default()
            };
        }
        let jobs: Vec<_> = self
            .jobs
            .iter()
            .filter(|(_, (what, _))| matches!(what, What::Load(_)))
            .map(|(job, _)| *job)
            .collect();
        jobs.into_iter().for_each(|job| self.cancel(job));
        self.release(None, None);
    }

    fn job_ended(&mut self, Ended { job, result }: Ended) {
        let what = self.jobs.remove(&job).map(|(what, _)| what);
        match (what, result) {
            (Some(What::Open(source)), Ok(Done::Opened(view, snapshot))) => {
                let Some(open) = self.sources.get_mut(&source) else {
                    self.unused.push(view.name);
                    return;
                };
                open.view = Some((view.name, view.changes));
                // Everybody who asked for the same meanwhile gets the same rows.
                for query in self.lives.values_mut() {
                    if (query.next.as_ref()).is_some_and(|next| next.source == Some(source)) {
                        query.loaded(source, snapshot.clone());
                    }
                }
                self.release(None, None);
            }
            (Some(What::Open(source)), Err(answer)) => self.source_failed(source, answer),
            (Some(What::Load(live)), result) => {
                let Some(query) = self.lives.get_mut(&live) else {
                    return;
                };
                let source = query.next.as_ref().and_then(|next| next.source);
                match (result, source) {
                    (Ok(Done::Loaded(snapshot)), Some(source)) => query.loaded(source, snapshot),
                    (Err(answer), _) => {
                        *query = Live {
                            ended: Some(answer),
                            ..Live::default()
                        };
                    }
                    _ => {}
                }
                self.release(None, None);
            }
            // Nobody has waited for it.
            (_, Ok(Done::Opened(view, _))) => self.unused.push(view.name),
            _ => {}
        }
    }

    /// Read up to the goal. Returns whether everything was read.
    fn follow(&mut self) -> bool {
        let Some(goal) = self.goal else {
            return true;
        };
        let mut left = ROWS_PER_TURN;
        let mut failed = Vec::new();
        for (&no, source) in &mut self.sources {
            let Some((_, changes)) = &mut source.view else {
                continue;
            };
            loop {
                match changes.next(goal) {
                    Ok(Some((commit, rows))) => {
                        left = left.saturating_sub(rows.len().max(1));
                        deliver(&mut self.lives, no, commit, &rows);
                        if left == 0 {
                            return false;
                        }
                    }
                    Ok(None) => break,
                    Err(err) => {
                        failed.push((no, err));
                        break;
                    }
                }
            }
        }
        for (source, err) in failed {
            self.app.write_text(&err.to_string());
            self.source_failed(source, answer(&err));
        }
        self.version = goal;
        self.goal = None;
        true
    }

    /// Give the app what has changed, if it waits for it.
    fn answer(&mut self) {
        if self.take.is_none() {
            return;
        }
        let mut parts = Vec::new();
        let mut ended = Vec::new();
        for (&live, query) in &mut self.lives {
            let mut add = |change| parts.push(Part { live, change });
            if let Some(answer) = query.ended {
                add(Change::Ended(answer));
                ended.push(live);
                continue;
            }
            if let Some(next) = query.next.take_if(|next| next.ready.is_some())
                && let Some((rows, now)) = next.ready
            {
                query.now = Some(now);
                add(Change::Snapshot(rows));
            }
            let Some(now) = &mut query.now else {
                continue;
            };
            if !now.waiting.is_empty() {
                match batch_of(&now.schema, now.waiting.take()) {
                    Ok(batch) => add(Change::Delta(batch)),
                    Err(reason) => {
                        self.app.write_text(&reason);
                        add(Change::Ended(Answer::Internal));
                        ended.push(live);
                    }
                }
            }
        }
        for live in &ended {
            self.lives.remove(live);
        }
        self.release(None, None);
        self.told = false;
        self.inbox.taken(&ended);
        if let Some(take) = self.take.take() {
            take(Ok(Bundle {
                version: self.version,
                parts,
            }));
        }
    }

    fn tell(&mut self) {
        if !self.told && !self.closed && self.lives.values().any(Live::has_news) {
            self.told = true;
            (self.on_changed)();
        }
    }

    /// Let the threads for queries do what is missing, as many things at once as an app can have
    /// queries.
    fn start_jobs(&mut self) {
        while self.jobs.len() < MAX_JOBS
            && let Some(name) = self.unused.pop()
        {
            self.start(What::Drop, |app, reply| drop_view(app, name, reply));
        }
        let waiting: Vec<_> = (self.lives.iter())
            .filter(|(_, query)| (query.next.as_ref()).is_some_and(|next| next.source.is_none()))
            .map(|(live, _)| *live)
            .collect();
        for live in waiting {
            if self.jobs.len() >= MAX_JOBS {
                break;
            }
            let Some(next) = self.lives.get(&live).and_then(|query| query.next.as_ref()) else {
                continue;
            };
            let key = Arc::clone(&next.key);
            let found = self.sources.iter().find(|(_, source)| source.key == key);
            let found = found.map(|(no, source)| (*no, source.view.as_ref()));
            let (source, job) = match found {
                // Its rows are for everybody who waits for it.
                Some((no, None)) => (no, None),
                Some((no, Some((name, _)))) => {
                    let name = name.clone();
                    let load = |app, reply| load_view(app, name, reply);
                    (no, Some(self.start(What::Load(live), load)))
                }
                None => {
                    let no = self.number();
                    self.sources.insert(
                        no,
                        Source {
                            key: Arc::clone(&key),
                            view: None,
                        },
                    );
                    self.start(What::Open(no), |app, reply| open_view(app, key, reply));
                    (no, None)
                }
            };
            if let Some(next) = self
                .lives
                .get_mut(&live)
                .and_then(|query| query.next.as_mut())
            {
                (next.source, next.job) = (Some(source), job);
            }
        }
    }

    fn start(
        &mut self,
        what: What,
        job: impl FnOnce(Arc<Inner>, Reply) -> crate::reader::Job,
    ) -> u64 {
        let number = self.number();
        let job = job(
            Arc::clone(&self.app),
            Reply::new(Arc::clone(&self.inbox), number),
        );
        // Without a thread for it, the reply says so.
        let handle = Reader::start_job(&self.reader, &self.app, job).ok();
        self.jobs.insert(number, (what, handle));
        number
    }
}

/// Give the changes of a source to its queries.
fn deliver(lives: &mut BTreeMap<LiveId, Live>, source: u64, commit: u64, rows: &Weighted) {
    for query in lives.values_mut() {
        if let Some(now) = query.now.as_mut().filter(|now| now.source == source) {
            now.add(commit, rows);
        }
        let next = (query.next.as_mut()).filter(|next| next.source == Some(source));
        match next {
            Some(Next {
                ready: Some((_, now)),
                ..
            }) => now.add(commit, rows),
            Some(next) => next.changes.push((commit, rows.clone())),
            None => {}
        }
    }
}
