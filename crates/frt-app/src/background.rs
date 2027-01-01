//! Applies large bundles on a second thread, while the table still shows the rows from before.

use std::fmt;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread;

use crate::bundle::{Bundle, BundleError, Change, ChangeSummary};
use crate::row::Row;
use crate::table::{LiveTable, State, Status};

type Job = Box<dyn FnOnce() + Send>;

/// A thread that prepares updates one after the other, for any number of tables. It sleeps while
/// there is nothing to do, and ends when the worker and all its updates are dropped.
pub struct Worker {
    jobs: Sender<Job>,
}

impl Worker {
    pub fn new() -> io::Result<Self> {
        let (jobs, waiting) = channel::<Job>();
        let run = move || {
            for job in waiting {
                // A job reports its own panic. This one can only come from dropping old rows.
                _ = catch_unwind(AssertUnwindSafe(job));
            }
        };
        thread::Builder::new()
            .name("frt-app-tables".into())
            .spawn(run)?;
        Ok(Self { jobs })
    }

    /// If the thread is gone, the job is dropped.
    pub(crate) fn run(&self, job: impl FnOnce() + Send + 'static) {
        _ = self.jobs.send(Box::new(job));
    }
}

impl fmt::Debug for Worker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Worker")
    }
}

/// An update that a [`Worker`] still works on.
#[must_use = "the table refuses changes until the update is committed"]
pub struct Preparation<R: Row> {
    result: Receiver<PreparedUpdate<R>>,
    /// What to return if the worker is gone.
    base: Arc<State<R>>,
    number: u64,
    jobs: Sender<Job>,
}

/// A finished update. [`LiveTable::commit_prepared`] shows it.
#[must_use = "the table refuses changes until the update is committed"]
pub struct PreparedUpdate<R: Row> {
    /// The rows that the update belongs to.
    base: Arc<State<R>>,
    /// Which update of its table it is.
    number: u64,
    next: Result<Next<R>, BundleError>,
    jobs: Sender<Job>,
}

struct Next<R: Row> {
    state: State<R>,
    summary: ChangeSummary<R::Key>,
    is_reset: bool,
}

impl<R: Row> Preparation<R> {
    /// The update if it is ready.
    pub fn try_finish(self) -> Result<PreparedUpdate<R>, Self> {
        match self.result.try_recv() {
            Ok(update) => Ok(update),
            Err(TryRecvError::Empty) => Err(self),
            Err(TryRecvError::Disconnected) => Ok(self.failed()),
        }
    }

    /// Wait until it is ready.
    pub fn finish(self) -> PreparedUpdate<R> {
        self.result.recv().unwrap_or_else(|_| self.failed())
    }

    fn failed(self) -> PreparedUpdate<R> {
        PreparedUpdate {
            base: self.base,
            number: self.number,
            next: Err(BundleError::Worker("it has ended".into())),
            jobs: self.jobs,
        }
    }
}

impl<R: Row> LiveTable<R> {
    /// Let the worker compute the table after this bundle. Until the result is
    /// [committed](LiveTable::commit_prepared), the table shows its present rows and refuses other
    /// changes. A snapshot or a reset is still possible, also as another prepared update, and this one
    /// is then outdated.
    ///
    /// The worker calls `ready` when the update is finished, so that nobody has to ask for it all the
    /// time.
    pub fn prepare_update(
        &mut self,
        bundle: Bundle,
        worker: &Worker,
        ready: impl FnOnce() + Send + 'static,
    ) -> Result<Preparation<R>, BundleError> {
        let is_reset = matches!(bundle.change, Change::Reset);
        let incoming = self.admit(bundle)?;
        let (sender, result) = channel();
        let (base, schema) = (Arc::clone(&self.state), Arc::clone(self.schema()));
        let jobs = worker.jobs.clone();
        self.last_prepared += 1;
        let number = self.last_prepared;
        let job = move || {
            let next = catch_unwind(AssertUnwindSafe(|| {
                let (state, summary) = base.next(&schema, incoming)?;
                Ok(Next {
                    state,
                    summary,
                    is_reset,
                })
            }));
            let next = next.unwrap_or_else(|_| Err(BundleError::Worker("it panicked".into())));
            // Nobody waits for it anymore if this fails.
            _ = sender.send(PreparedUpdate {
                base,
                number,
                next,
                jobs,
            });
            ready();
        };
        let preparation = Preparation {
            result,
            base: Arc::clone(&self.state),
            number,
            jobs: worker.jobs.clone(),
        };
        // If the thread is gone, the job is dropped, and with it the sender of the result.
        _ = worker.jobs.send(Box::new(job));
        self.status = Status::Preparing;
        Ok(preparation)
    }

    /// Show a prepared update. This only swaps the rows. The worker frees the old ones, so their
    /// batches are released a bit later.
    ///
    /// It is an error if the bundle could not be applied, or if the table has got other rows since,
    /// or prepares a later update. An outdated update changes nothing.
    pub fn commit_prepared(
        &mut self,
        update: PreparedUpdate<R>,
    ) -> Result<ChangeSummary<R::Key>, BundleError> {
        let PreparedUpdate {
            base,
            number,
            next,
            jobs,
        } = update;
        // The update keeps its base, so another state cannot have the same address.
        let is_last = Arc::ptr_eq(&base, &self.state) && number == self.last_prepared;
        if !is_last || self.status != Status::Preparing {
            _ = jobs.send(Box::new(move || drop((base, next))));
            return Err(BundleError::Outdated);
        }
        let next = next.inspect_err(|_| self.status = Status::NeedsSnapshot)?;
        self.status = match next.is_reset {
            true => Status::NeedsSnapshot,
            false => Status::Current,
        };
        let old = std::mem::replace(&mut self.state, Arc::new(next.state));
        _ = jobs.send(Box::new(move || drop((base, old))));
        Ok(next.summary)
    }
}
