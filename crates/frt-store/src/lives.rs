//! One live query: what the app has of it, what it gets next, and what waits meanwhile.

use std::sync::Arc;

use arrow_schema::SchemaRef;

use crate::answer::Answer;
use crate::grant::Rights;
use crate::live::LiveKey;
use crate::regions::{NoRoom, Place, Stored};
use crate::source::Snapshot;
use crate::waiting::{Waiting, Weighted, memory_of};

/// If more waits for the app, a new snapshot replaces it. For a small result, that is already the
/// case if its changes are larger than itself.
const MAX_WAITING_BYTES: usize = 4 << 20;
const MIN_WAITING_BYTES: usize = 64 << 10;
/// The same for all live queries of an app. Then the largest one gets a new snapshot.
pub(crate) const MAX_ALL_WAITING_BYTES: usize = 16 << 20;
/// Rows of an app that are there, but not taken yet. A query whose rows do not fit ends.
pub(crate) const MAX_READY_BYTES: usize = 64 << 20;
/// How often the rows are read if more changes than allowed come meanwhile.
const MAX_LOADS: u8 = 3;

#[derive(Default)]
pub(crate) struct Live {
    /// What the app has.
    pub(crate) now: Option<Now>,
    /// Replaces `now` when the app takes it. Until then, `now` stays up to date: if the app wants
    /// other values again, it never gets these rows, and could not tell them from the later ones.
    pub(crate) next: Option<Next>,
    /// The app does not know yet that it is over.
    pub(crate) ended: Option<Answer>,
}

pub(crate) struct Now {
    key: Arc<LiveKey>,
    source: u64,
    /// Later changes count.
    from: u64,
    schema: SchemaRef,
    /// Changes since the last bundle, or since the snapshot.
    waiting: Waiting,
    /// Those of them that are in their place already. Then the bundle had to wait for rows.
    pub(crate) packed: Vec<Stored>,
    /// The most bytes that can wait.
    limit: usize,
}

pub(crate) struct Next {
    pub(crate) key: Arc<LiveKey>,
    /// Not there before it is the turn of this query.
    pub(crate) source: Option<u64>,
    /// What the app has is no longer kept up to date, so the next bundle must have these rows.
    due: bool,
    /// How often its rows were read for nothing.
    loads: u8,
    pub(crate) step: Step,
}

pub(crate) enum Step {
    /// Has to wait for a free job, or for the app to take a bundle if it is `asleep`.
    Waiting { asleep: bool },
    /// Its source is being opened, and brings the rows.
    Opening,
    /// A job reads the rows of a source that was already there.
    Loading {
        job: u64,
        /// Since the job was started, because nobody knows yet when it reads.
        changes: Vec<(u64, Weighted)>,
        bytes: usize,
    },
    /// The rows, and what follows them.
    Ready {
        rows: Vec<Stored>,
        bytes: usize,
        now: Now,
    },
}

impl Now {
    /// Rows of its source.
    fn add(&mut self, commit: u64, rows: &Weighted) {
        if commit > self.from {
            for (row, weight) in rows {
                if let Some(row) = self.key.choose(row) {
                    self.waiting.add(row, *weight);
                }
            }
        }
    }

    fn is_full(&self) -> bool {
        self.waiting.bytes() > self.limit
    }

    /// Put the changes where the app can read them. If there is no room, nothing has happened.
    fn pack(&mut self, place: &Place, rights: &Arc<Rights>, most: usize) -> Result<(), NoRoom> {
        if !self.waiting.is_empty() {
            let batch = self.waiting.batch(&self.schema).map_err(NoRoom::Failed)?;
            self.packed.push(place.put(batch, rights, most)?);
            self.waiting.clear();
        }
        Ok(())
    }
}

impl Next {
    fn new(key: Arc<LiveKey>, due: bool) -> Self {
        Self {
            key,
            source: None,
            due,
            loads: 0,
            step: Step::Waiting { asleep: false },
        }
    }

    fn job(&self) -> Option<u64> {
        match self.step {
            Step::Loading { job, .. } => Some(job),
            _ => None,
        }
    }

    /// Its rows were there and the app knew it. Now they come again, once it asks for them.
    fn sleep(&mut self) {
        self.due = true;
        self.loads = 0;
        self.step = Step::Waiting { asleep: true };
    }
}

impl Live {
    /// The app wants these values. Returns the job that nobody needs anymore.
    pub(crate) fn wish(&mut self, key: Arc<LiveKey>) -> Option<u64> {
        let due = self.next.as_ref().is_some_and(|next| next.due);
        let before = self.next.replace(Next::new(key, due));
        before.and_then(|next| next.job())
    }

    /// The same for all of its jobs.
    pub(crate) fn end(&mut self, answer: Answer) -> Option<u64> {
        let job = self.next.as_ref().and_then(Next::job);
        *self = Self {
            ended: Some(answer),
            ..Self::default()
        };
        job
    }

    pub(crate) fn uses(&self, source: u64) -> bool {
        self.now.as_ref().is_some_and(|now| now.source == source)
            || (self.next.as_ref()).is_some_and(|next| next.source == Some(source))
    }

    /// Whether the changes of this source are kept for it.
    pub(crate) fn collects(&self, source: u64) -> bool {
        self.now.as_ref().is_some_and(|now| now.source == source)
            || self.next.as_ref().is_some_and(|next| {
                next.source == Some(source)
                    && matches!(next.step, Step::Loading { .. } | Step::Ready { .. })
            })
    }

    pub(crate) fn has_news(&self) -> bool {
        self.ended.is_some()
            || (self.now.as_ref())
                .is_some_and(|now| !now.waiting.is_empty() || !now.packed.is_empty())
            || self.next.as_ref().is_some_and(|next| {
                matches!(
                    next.step,
                    Step::Ready { .. } | Step::Waiting { asleep: true }
                )
            })
    }

    /// Whether a bundle has to wait for it.
    pub(crate) fn is_missing(&self) -> bool {
        (self.next.as_ref())
            .is_some_and(|next| next.due && !matches!(next.step, Step::Ready { .. }))
    }

    /// Whether it needs a job to go on.
    pub(crate) fn can_start(&self) -> bool {
        let step = self.next.as_ref().map(|next| &next.step);
        matches!(step, Some(Step::Waiting { asleep: false }))
    }

    /// The app asks for a bundle.
    pub(crate) fn wake(&mut self) {
        if let Some(Next {
            step: Step::Waiting { asleep },
            ..
        }) = &mut self.next
        {
            *asleep = false;
        }
    }

    /// The app takes nothing, and its sources are gone. Nothing is read before it asks again.
    pub(crate) fn rest(&mut self) {
        if let Some(Next {
            step: Step::Waiting { asleep },
            ..
        }) = &mut self.next
        {
            *asleep = true;
        }
    }

    /// Whether it still needs a job, or waits for one.
    pub(crate) fn is_coming(&self) -> bool {
        (self.next.as_ref()).is_some_and(|next| !matches!(next.step, Step::Ready { .. }))
    }

    /// Its source is there, but has no rows. So they have to be read.
    pub(crate) fn opened(&mut self) {
        if let Some(next) = &mut self.next {
            next.step = Step::Waiting { asleep: false };
        }
    }

    /// The new rows are there.
    pub(crate) fn loaded(&mut self, source: u64, snapshot: Snapshot) {
        let Some(next) = &mut self.next else {
            return;
        };
        let mut now = Now {
            key: Arc::clone(&next.key),
            source,
            from: snapshot.at,
            schema: snapshot.schema,
            waiting: Waiting::default(),
            packed: Vec::new(),
            limit: snapshot.bytes.clamp(MIN_WAITING_BYTES, MAX_WAITING_BYTES),
        };
        if let Step::Loading { changes, .. } = &mut next.step {
            for (commit, rows) in std::mem::take(changes) {
                now.add(commit, &rows);
            }
        }
        next.source = Some(source);
        next.step = Step::Ready {
            rows: snapshot.rows,
            bytes: snapshot.bytes,
            now,
        };
    }

    /// Give it the changes of a source.
    pub(crate) fn deliver(&mut self, source: u64, commit: u64, rows: &Weighted) {
        if let Some(now) = self.now.as_mut().filter(|now| now.source == source) {
            now.add(commit, rows);
        }
        let next = (self.next.as_mut()).filter(|next| next.source == Some(source));
        let Some(Next { key, step, .. }) = next else {
            return;
        };
        match step {
            Step::Ready { now, .. } => now.add(commit, rows),
            Step::Loading { changes, bytes, .. } => {
                // With the columns in front, because all changes are compared in the end.
                let chosen = rows.iter().filter(|(row, _)| key.choose(row).is_some());
                let chosen: Weighted = chosen.cloned().collect();
                if !chosen.is_empty() {
                    *bytes += chosen.iter().map(|(row, _)| memory_of(row)).sum::<usize>();
                    changes.push((commit, chosen));
                }
            }
            _ => {}
        }
    }

    /// The bytes of all changes that wait, for the app or for the rows.
    pub(crate) fn waiting_bytes(&self) -> usize {
        self.waiting_now() + self.waiting_next()
    }

    fn waiting_now(&self) -> usize {
        self.now.as_ref().map_or(0, |now| now.waiting.bytes())
    }

    fn waiting_next(&self) -> usize {
        match self.next.as_ref().map(|next| &next.step) {
            Some(Step::Ready { now, .. }) => now.waiting.bytes(),
            Some(Step::Loading { bytes, .. }) => *bytes,
            _ => 0,
        }
    }

    /// The bytes of the rows that the app has not taken yet.
    pub(crate) fn ready_bytes(&self) -> usize {
        match self.next.as_ref().map(|next| &next.step) {
            Some(Step::Ready { bytes, .. }) => *bytes,
            _ => 0,
        }
    }

    fn is_ready(&self) -> bool {
        (self.next.as_ref()).is_some_and(|next| matches!(next.step, Step::Ready { .. }))
    }

    /// Put the changes for the next bundle where the app can read them.
    pub(crate) fn pack(
        &mut self,
        place: &Place,
        rights: &Arc<Rights>,
        most: usize,
    ) -> Result<(), NoRoom> {
        let now = match &mut self.next {
            Some(Next {
                step: Step::Ready { now, .. },
                ..
            }) => Some(now),
            _ => self.now.as_mut(),
        };
        now.map_or(Ok(()), |now| now.pack(place, rights, most))
    }

    /// Whether new rows could replace what the app has.
    pub(crate) fn can_start_again(&self) -> bool {
        self.now.is_some() && !self.is_ready()
    }

    /// There is no room for its changes, so the app gets new rows instead. If these are already
    /// there, nothing helps.
    pub(crate) fn start_again(&mut self) {
        if self.is_ready() {
            self.end(Answer::TooLarge);
        } else {
            self.now_is_lost(true);
        }
    }

    /// Drop the changes that are too many. Returns a job that nobody needs anymore.
    pub(crate) fn trim(&mut self) -> Option<u64> {
        if self.now.as_ref().is_some_and(Now::is_full) {
            self.now_is_lost(true);
        }
        let full = match self.next.as_ref().map(|next| &next.step) {
            Some(Step::Ready { now, .. }) => now.is_full(),
            Some(Step::Loading { bytes, .. }) => *bytes > MAX_WAITING_BYTES,
            _ => false,
        };
        if full { self.next_is_full() } else { None }
    }

    /// The same for the larger part of what waits, although it is not too much on its own.
    pub(crate) fn drop_waiting(&mut self) -> Option<u64> {
        if self.waiting_now() >= self.waiting_next() {
            self.now_is_lost(true);
            None
        } else {
            self.next_is_full()
        }
    }

    fn next_is_full(&mut self) -> Option<u64> {
        let next = self.next.as_mut()?;
        let job = next.job();
        if job.is_none() {
            next.sleep();
            return None;
        }
        next.loads += 1;
        if next.loads >= MAX_LOADS {
            // Others write faster than its rows can be read.
            return self.end(Answer::Busy);
        }
        next.step = Step::Waiting { asleep: false };
        job
    }

    /// The app has rows that will not change anymore. The source can still `be_there`.
    fn now_is_lost(&mut self, is_there: bool) {
        let Some(now) = self.now.take() else {
            return;
        };
        if let Some(next) = &mut self.next {
            next.due = true;
            return;
        }
        let mut next = Next::new(now.key, true);
        next.source = is_there.then_some(now.source);
        next.sleep();
        self.next = Some(next);
    }

    /// A source is gone. Returns a job that nobody needs anymore.
    pub(crate) fn source_is_lost(&mut self, source: u64) -> Option<u64> {
        if self.now.as_ref().is_some_and(|now| now.source == source) {
            self.now_is_lost(false);
        }
        let next = self.next.as_mut();
        let next = next.filter(|next| next.source == Some(source))?;
        next.source = None;
        match next.step {
            Step::Ready { .. } => next.sleep(),
            Step::Loading { .. } | Step::Opening => {
                let job = next.job();
                next.step = Step::Waiting { asleep: false };
                return job;
            }
            Step::Waiting { .. } => {}
        }
        None
    }
}
