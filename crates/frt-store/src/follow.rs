//! The one thread that reads changes for all live queries.
//!
//! After each commit, it merges what has changed for the queries of each app. It owns everything
//! that it works with, and others only leave it messages. So nobody who writes ever waits for it.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Instant;

use crate::answer::{Answer, answer, is_outdated};
use crate::app::Inner;
use crate::bundle::{Bundle, Change, LiveId, Part};
use crate::grant::Rights;
use crate::inbox::{Ended, Inbox, Reply, Taker, Wake};
use crate::limits::Deadline;
use crate::live::LiveKey;
use crate::lives::{Live, MAX_ALL_WAITING_BYTES, MAX_READY_BYTES, Next, Step};
use crate::own::Own;
use crate::reader::{JobHandle, MAX_JOBS, Reader};
use crate::regions::{MAX_CHANGES_BYTES, MAX_LIVE_BYTES, NoRoom, Place};
use crate::source::{Changes, Done, Failed, drop_view, load_list, load_view, open_view};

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
    /// The thread does nothing while somebody holds it.
    #[cfg(test)]
    pub(crate) hold: Mutex<()>,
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
            #[cfg(test)]
            hold: Mutex::new(()),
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
        place: Place,
        on_changed: Box<dyn Fn() + Send>,
    ) -> Result<(), Answer> {
        let group = Following {
            app: Arc::clone(app),
            reader: Arc::clone(&self.reader),
            inbox: Arc::clone(inbox),
            place,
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
            patience: None,
            unread: None,
            rights: None,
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
            #[cfg(test)]
            let _held = lock(&self.hold);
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

struct Source {
    /// Of the query that needed it first.
    key: Arc<LiveKey>,
    /// When the job began that creates its view.
    opened: Instant,
    /// The name of the view and its changes, once it is there.
    view: Option<(String, Changes)>,
}

/// Why a source does not deliver anything anymore.
enum Lost {
    /// The app reads something else now, or it was too slow to follow.
    Replaceable,
    /// fdb has given up its view.
    GivenUp(Answer),
    Failed(Answer),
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

struct Unread {
    since: Instant,
    /// When the app loses its views. The alarm wakes the thread then.
    until: Instant,
    _alarm: Deadline,
}

/// The live queries of one app.
struct Following {
    app: Arc<Inner>,
    reader: Arc<Reader>,
    inbox: Arc<Inbox>,
    /// Where rows go until the app has them.
    place: Place,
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
    /// When `take` gets an answer even if rows are missing. Set while it waits for them.
    patience: Option<(Instant, Deadline)>,
    /// Set while the app has views, but does not take what it was told of.
    unread: Option<Unread>,
    /// The rights for which the sources were last asked for changes. `None` before the first bundle.
    rights: Option<Arc<Rights>>,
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
            self.take = Some(take.taker);
            self.place.release(&take.released);
        }
        self.place.release(&news.released);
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
            self.end(|_| true, Answer::Closed);
            self.lives.clear();
            self.patience = None;
        }
        let finished = self.follow() && self.answer(own) && self.start_jobs();
        self.tell();
        let rests = self.rest();
        #[cfg(test)]
        for (peak, bytes) in [Live::waiting_bytes, Live::ready_bytes].iter().enumerate() {
            let bytes = self.lives.values().map(bytes).sum();
            self.app.shared.peaks[peak].fetch_max(bytes, Ordering::Relaxed);
        }
        // The views are still to be dropped.
        finished && !rests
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
        let job = match key {
            Some(key) => {
                let query = self.lives.entry(live).or_default();
                // One that is over stays so. The app learns it from the next bundle.
                if query.ended.is_some() {
                    return;
                }
                query.wish(key)
            }
            None => {
                let Some(mut query) = self.lives.remove(&live) else {
                    return;
                };
                query.end(Answer::Closed)
            }
        };
        self.release(job, None);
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
        cancel(&mut self.jobs, job);
    }

    /// End some queries.
    fn end(&mut self, which: impl Fn(&Live) -> bool, answer: Answer) {
        let lives = self.lives.values_mut().filter(|query| which(query));
        let jobs: Vec<_> = lives.filter_map(|query| query.end(answer)).collect();
        jobs.into_iter().for_each(|job| self.cancel(job));
        self.release(None, None);
    }

    /// Everything that uses this source is over.
    fn source_failed(&mut self, source: u64, answer: Answer) {
        self.end(|query| query.uses(source), answer);
        self.release(None, Some(source));
    }

    /// Everything that uses this source needs another one.
    fn source_lost(&mut self, source: u64) {
        let lives = self.lives.values_mut();
        let jobs: Vec<_> = lives
            .filter_map(|query| query.source_is_lost(source))
            .collect();
        jobs.into_iter().for_each(|job| self.cancel(job));
        self.release(None, Some(source));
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
                // Everybody who asked for the same meanwhile gets the same rows. Lists read their own.
                let mut found = Vec::new();
                for (&live, query) in &mut self.lives {
                    if matches!(&query.next, Some(Next { source: Some(no), step: Step::Opening, .. }) if *no == source)
                    {
                        match &snapshot {
                            Some(snapshot) => {
                                query.loaded(source, snapshot.clone());
                                found.push(live);
                            }
                            None => query.opened(),
                        }
                    }
                }
                self.limit_ready(&found);
                self.release(None, None);
            }
            (Some(What::Open(source)), Err(Failed::Outdated)) => self.source_lost(source),
            (Some(What::Open(source)), Err(Failed::With(answer))) => {
                self.source_failed(source, answer);
            }
            (Some(What::Load(live)), result) => {
                let Some(query) = self.lives.get_mut(&live) else {
                    return;
                };
                let source = query.next.as_ref().and_then(|next| next.source);
                match (result, source) {
                    (Ok(Done::Loaded(snapshot)), Some(source)) => {
                        query.loaded(source, snapshot);
                        self.limit_ready(&[live]);
                    }
                    // Its source is lost as well, so it needs another one.
                    (Err(Failed::Outdated), Some(source)) => {
                        query.source_is_lost(source);
                    }
                    (Err(Failed::With(answer)), _) => {
                        query.end(answer);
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

    /// End queries of these if the rows that nobody has taken yet need too much memory.
    fn limit_ready(&mut self, new: &[LiveId]) {
        let mut bytes: usize = self.lives.values().map(Live::ready_bytes).sum();
        for live in new.iter().rev() {
            if bytes <= MAX_READY_BYTES {
                return;
            }
            if let Some(query) = self.lives.get_mut(live) {
                bytes -= query.ready_bytes();
                query.end(Answer::TooLarge);
            }
        }
    }

    /// Read up to the goal. Returns whether everything was read.
    fn follow(&mut self) -> bool {
        let Some(goal) = self.goal else {
            return true;
        };
        let mut left = ROWS_PER_TURN;
        let mut lost = Vec::new();
        for (&no, source) in &mut self.sources {
            let Some((name, changes)) = &mut source.view else {
                continue;
            };
            loop {
                let has_use = self.lives.values().any(|query| query.collects(no));
                match changes.next(goal, has_use) {
                    Ok(Some((commit, rows))) => {
                        left = left.saturating_sub(rows.len().max(1));
                        let mut jobs = Vec::new();
                        for query in self.lives.values_mut() {
                            query.deliver(no, commit, &rows);
                            jobs.extend(query.trim());
                        }
                        limit_all(&mut self.lives, &mut jobs);
                        for job in jobs {
                            cancel(&mut self.jobs, job);
                        }
                        if left == 0 {
                            // What is lost says so again.
                            return false;
                        }
                    }
                    Ok(None) => break,
                    Err(err) => {
                        lost.push((no, why_lost(&self.app, name, &err)));
                        break;
                    }
                }
            }
            #[cfg(test)]
            if self.take.is_some() {
                self.app.own.at(crate::own::Moment::SourceRead);
            }
        }
        self.lose(lost);
        self.version = goal;
        self.goal = None;
        true
    }

    /// These sources will deliver nothing more.
    fn lose(&mut self, lost: Vec<(u64, Lost)>) {
        let given_up = lost.iter().filter_map(|(no, why)| match why {
            Lost::GivenUp(answer) => self.sources.get(no).map(|source| {
                let view = (source.key.number, source.opened);
                (*no, *answer, view)
            }),
            _ => None,
        });
        let given_up: Vec<_> = given_up.collect();
        let views: Vec<_> = given_up.iter().map(|(.., view)| *view).collect();
        // Together, because one commit can end several.
        let again = (self.app.shared.given_up()).add(&views, Instant::now());
        for ((no, answer, _), again) in given_up.into_iter().zip(again) {
            if again {
                self.source_failed(no, answer);
            } else {
                self.source_lost(no);
            }
        }
        for (no, why) in lost {
            match why {
                Lost::Replaceable => self.source_lost(no),
                Lost::Failed(answer) => self.source_failed(no, answer),
                Lost::GivenUp(_) => {}
            }
        }
    }

    /// Give the app what has changed, if it waits for it. Returns whether there is nothing more to
    /// do before somebody wakes the thread.
    fn answer(&mut self, own: &Own) -> bool {
        if self.take.is_none() {
            return true;
        }
        if self.must_wait() {
            return true;
        }
        // Once a change of the rights has returned, no bundle can have anything from before. The
        // rights cannot change while this one is made and handed over.
        let Some(all_rights) = own.try_keep_rights() else {
            return true;
        };
        let rights = all_rights.get(&self.app.id);
        let rights = rights.filter(|_| !self.app.shared.is_removed());
        match rights {
            None => {
                self.end(|query| query.ended.is_none(), Answer::Revoked);
                self.rights = None;
            }
            Some(rights) if !(self.rights.as_ref()).is_some_and(|old| Arc::ptr_eq(old, rights)) => {
                // From here on, the sources know them. So ask them once more.
                self.rights = Some(Arc::clone(rights));
                self.goal = Some(own.version());
                return false;
            }
            Some(_) => {}
        }
        if let Some(rights) = rights {
            self.put_changes(rights);
            if self.must_wait() {
                return true;
            }
        }
        self.patience = None;
        let mut parts = Vec::new();
        let mut ended = Vec::new();
        for (&live, query) in &mut self.lives {
            let mut add = |change| parts.push(Part { live, change });
            if let Some(answer) = query.ended {
                add(Change::Ended(answer));
                ended.push(live);
                continue;
            }
            if let Some(next) = (query.next).take_if(|next| matches!(next.step, Step::Ready { .. }))
                && let Step::Ready { rows, now, .. } = next.step
            {
                query.now = Some(now);
                add(Change::Snapshot(rows));
            }
            let packed = query.now.iter_mut().flat_map(|now| now.packed.drain(..));
            packed.map(Change::Delta).for_each(add);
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
        true
    }

    /// Whether the app has to wait for rows. Not longer than the queries may take that are missing,
    /// of which only some can run at once.
    fn must_wait(&mut self) -> bool {
        self.lives.values_mut().for_each(Live::wake);
        if !self.lives.values().any(Live::is_missing) {
            return false;
        }
        let now = Instant::now();
        let until = match &self.patience {
            Some((until, _)) => *until,
            None => {
                let coming = self.lives.values().filter(|query| query.is_coming());
                let turns = coming.count().div_ceil(MAX_JOBS).max(1) as u32;
                let until = now + self.app.shared.query_time() * turns;
                let wake = Arc::clone(self.inbox.wake());
                let deadline = (self.reader.deadlines()).at(until, move || wake.wake());
                self.patience = Some((until, deadline));
                until
            }
        };
        if now >= until {
            self.end(Live::is_missing, Answer::Timeout);
        }
        now < until
    }

    /// Put all changes where the app can read them.
    ///
    /// If there is no room, the query of which the app holds most gets new rows. They replace its
    /// old ones with all changes since, so they need less. Nobody waits until the app has released
    /// those. A query whose new rows and changes do not fit either is over, so this ends: until the
    /// next bundle, each query begins again at most once.
    fn put_changes(&mut self, rights: &Arc<Rights>) {
        let mut full = Vec::new();
        let mut failed = Vec::new();
        for (&live, query) in &mut self.lives {
            match query.pack(&self.place, rights, MAX_CHANGES_BYTES) {
                Ok(()) => {}
                Err(NoRoom::Failed(reason)) => failed.push((live, reason)),
                Err(_) => full.push(live),
            }
        }
        for (live, reason) in failed {
            self.app.write_text(&reason);
            let query = self.lives.get_mut(&live);
            let job = query.and_then(|query| query.end(Answer::Internal));
            self.release(job, None);
        }
        if full.is_empty() {
            return;
        }
        let held = self.place.held();
        let able = (self.lives.iter_mut()).filter(|(_, query)| query.can_start_again());
        let largest = able
            .filter_map(|(live, query)| Some((held.get(&live.0)?, *live, query)))
            .max_by_key(|(bytes, ..)| **bytes);
        if let Some((_, _, query)) = largest {
            query.start_again();
        }
        for live in full {
            // The largest one has nothing left here.
            if let Some(query) = self.lives.get_mut(&live)
                && query.pack(&self.place, rights, MAX_LIVE_BYTES).is_err()
            {
                query.start_again();
            }
        }
    }

    fn tell(&mut self) {
        if !self.told && !self.closed && self.lives.values().any(Live::has_news) {
            self.told = true;
            (self.on_changed)();
        }
    }

    /// Drop the views of an app that has left changes unread for too long, mostly because it is hidden.
    /// Each commit has to compute them. Returns whether it has lost any.
    ///
    /// It knows that there is something to take. When it does, its queries get new rows.
    fn rest(&mut self) -> bool {
        if !self.told || self.take.is_some() || self.sources.is_empty() {
            self.unread = None;
            return false;
        }
        let now = Instant::now();
        let since = self.unread.as_ref().map_or(now, |unread| unread.since);
        // The user can change the time meanwhile.
        let until = since + self.app.shared.unread_time();
        if now < until {
            if !(self.unread.as_ref()).is_some_and(|unread| unread.until == until) {
                let wake = Arc::clone(self.inbox.wake());
                let alarm = (self.reader.deadlines()).at(until, move || wake.wake());
                self.unread = Some(Unread {
                    since,
                    until,
                    _alarm: alarm,
                });
            }
            return false;
        }
        self.unread = None;
        let sources: Vec<_> = self.sources.keys().copied().collect();
        for source in sources {
            self.source_lost(source);
        }
        self.lives.values_mut().for_each(Live::rest);
        true
    }

    /// Let the threads for queries do what is missing, as many things at once as an app can have
    /// queries. Returns whether everything went well. Otherwise, a query has ended.
    fn start_jobs(&mut self) -> bool {
        while self.jobs.len() < MAX_JOBS
            && let Some(name) = self.unused.pop()
        {
            self.start(What::Drop, |app, _, reply| drop_view(app, name, reply));
        }
        let waiting = (self.lives.iter()).filter(|(_, query)| query.can_start());
        let waiting: Vec<_> = waiting.map(|(live, _)| *live).collect();
        let mut all = true;
        for live in waiting {
            if self.jobs.len() >= MAX_JOBS {
                break;
            }
            let Some(next) = self.lives.get(&live).and_then(|query| query.next.as_ref()) else {
                continue;
            };
            let key = Arc::clone(&next.key);
            let found = self
                .sources
                .iter()
                .find(|(_, source)| source.key.shares_source(&key));
            let found = found.map(|(no, source)| (*no, source.view.as_ref()));
            let (source, step) = match found {
                // Its rows are for everybody who waits for it.
                Some((no, None)) => (no, Step::Opening),
                Some((no, Some((name, _)))) => {
                    let name = name.clone();
                    let job = self.start(What::Load(live), |app, place, reply| match key.list {
                        Some(_) => load_list(app, key, place, reply),
                        None => load_view(app, name, place, reply),
                    });
                    let (changes, bytes) = (Vec::new(), 0);
                    (
                        no,
                        Step::Loading {
                            job,
                            changes,
                            bytes,
                        },
                    )
                }
                None => {
                    let opened = Instant::now();
                    if self.app.shared.given_up().is_paused(opened) {
                        if let Some(query) = self.lives.get_mut(&live) {
                            query.end(Answer::Busy);
                        }
                        all = false;
                        continue;
                    }
                    let no = self.number();
                    let source = Source {
                        key: Arc::clone(&key),
                        opened,
                        view: None,
                    };
                    self.sources.insert(no, source);
                    self.start(What::Open(no), |app, place, reply| {
                        open_view(app, key, place, reply)
                    });
                    (no, Step::Opening)
                }
            };
            let query = self.lives.get_mut(&live);
            if let Some(next) = query.and_then(|query| query.next.as_mut()) {
                (next.source, next.step) = (Some(source), step);
            }
        }
        all
    }

    fn start(
        &mut self,
        what: What,
        job: impl FnOnce(Arc<Inner>, Place, Reply) -> crate::reader::Job,
    ) -> u64 {
        let number = self.number();
        let job = job(
            Arc::clone(&self.app),
            self.place.clone(),
            Reply::new(Arc::clone(&self.inbox), number),
        );
        // Without a thread for it, the reply says so.
        let handle = Reader::start_job(&self.reader, &self.app, job).ok();
        self.jobs.insert(number, (what, handle));
        number
    }
}

fn cancel(jobs: &mut BTreeMap<u64, (What, Option<JobHandle>)>, job: u64) {
    if let Some((what, handle)) = jobs.get_mut(&job) {
        *what = What::Unwanted;
        if let Some(handle) = handle.take() {
            handle.cancel();
        }
    }
}

/// Drop changes until not too much waits for all queries together.
fn limit_all(lives: &mut BTreeMap<LiveId, Live>, jobs: &mut Vec<u64>) {
    let mut bytes: usize = lives.values().map(Live::waiting_bytes).sum();
    while bytes > MAX_ALL_WAITING_BYTES
        && let Some(largest) = lives.values_mut().max_by_key(|query| query.waiting_bytes())
    {
        bytes -= largest.waiting_bytes();
        jobs.extend(largest.drop_waiting());
        bytes += largest.waiting_bytes();
    }
}

fn why_lost(app: &Inner, name: &str, err: &fdb::Error) -> Lost {
    match err {
        err if is_outdated(err) => Lost::Replaceable,
        fdb::Error::UserNotFound(_) => Lost::Replaceable,
        fdb::Error::CdcSlotExpired { .. } => {
            app.write_text(&format!("the store was too slow: {err}"));
            Lost::Replaceable
        }
        fdb::Error::ViewEvicted { .. } => {
            let original = app.own.why_given_up(name);
            app.write_text(&original.unwrap_or_else(|| err.to_string()));
            Lost::GivenUp(answer(err))
        }
        err => {
            app.write_text(&err.to_string());
            Lost::Failed(answer(err))
        }
    }
}
