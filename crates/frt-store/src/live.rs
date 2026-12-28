//! The live queries of an app, which it always sees at one common version.

use std::sync::Arc;
use std::sync::mpsc::channel;

use frt_ipc::BatchId;
use frt_sync::value::{Row, Value};

use crate::answer::Answer;
use crate::app::Inner;
use crate::bundle::{Bundle, LiveId};
use crate::follow::Follower;
pub use crate::inbox::MAX_LIVE;
use crate::inbox::{Inbox, Taker};
use crate::lists::Filter;
use crate::regions::Place;

/// Source identity within one group. Value compares floating point parameters by their bits.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct LiveKey {
    pub(crate) number: usize,
    pub(crate) params: Vec<Value>,
    /// If it is a list, which rows of its source belong to it.
    pub(crate) list: Option<Filter>,
    /// The values of the source. Lists that have the same share it.
    pub(crate) source_params: Vec<Value>,
}

impl LiveKey {
    pub(crate) fn shares_source(&self, other: &Self) -> bool {
        self.number == other.number && self.source_params == other.source_params
    }

    /// What this query has of a row of its source.
    pub(crate) fn choose<'a>(&self, row: &'a Row) -> Option<&'a [Value]> {
        match &self.list {
            Some(filter) => filter.choose(row),
            None => Some(row),
        }
    }
}

/// All live queries of an app. Dropping it ends them.
///
/// If the store itself fails while it follows them, every call answers `Internal` from then on. The
/// app can drop the group and open another one.
pub struct Group {
    app: Arc<Inner>,
    inbox: Arc<Inbox>,
}

impl Group {
    pub(crate) fn open(
        app: &Arc<Inner>,
        follower: &Follower,
        place: Place,
        on_changed: Box<dyn Fn() + Send>,
    ) -> Result<Self, Answer> {
        if app.shared.is_removed() {
            return Err(Answer::Revoked);
        }
        if !app.shared.open_group() {
            return Err(Answer::Busy);
        }
        // From here on, dropping it lets the app open another one.
        let group = Self {
            app: Arc::clone(app),
            inbox: Arc::new(Inbox::new(Arc::clone(follower.wake()))),
        };
        follower.add(app, &group.inbox, place, on_changed)?;
        Ok(group)
    }

    /// Follow a registered live query. Its rows come with a later [bundle](Self::take), when they
    /// are there. `Busy` for more than [`MAX_LIVE`].
    pub fn add(&self, number: usize, params: &[Value]) -> Result<LiveId, Answer> {
        self.inbox.add(self.app.live_key(number, params)?)
    }

    /// Follow the same query with other values. Until the bundle with the new snapshot, the old rows
    /// count and stay up to date. A later snapshot always has the values of the last call.
    /// `NotFound` if the query has ended.
    pub fn change(&self, live: LiveId, params: &[Value]) -> Result<(), Answer> {
        let number = self.inbox.number(live)?;
        self.inbox.change(live, self.app.live_key(number, params)?)
    }

    /// No later bundle has anything of this query.
    pub fn remove(&self, live: LiveId) {
        self.inbox.remove(live);
    }

    /// Everything that has changed since the last bundle, and up to now. A new query without its rows
    /// is left out. `Busy` if somebody else is taking one.
    pub fn take(&self) -> Result<Bundle, Answer> {
        let (sender, receiver) = channel();
        self.take_with(move |bundle| {
            let _ = sender.send(bundle);
        });
        receiver.recv().unwrap_or(Err(Answer::Internal))
    }

    /// The same without waiting. `taker` is called on the thread that all apps share, so it must
    /// only pass on what it gets.
    pub fn take_with(&self, taker: impl FnOnce(Result<Bundle, Answer>) + Send + 'static) {
        let taker = move |bundle: Result<Bundle<_>, _>| taker(bundle.map(Bundle::in_memory));
        self.inbox.take(Vec::new(), Box::new(taker));
    }

    /// The same for an app that has released batches. If it gets `Busy`, they are still its own.
    pub(crate) fn take_stored(&self, released: Vec<BatchId>, taker: Taker) {
        self.inbox.take(released, taker);
    }

    /// Counts from the next bundle on.
    pub(crate) fn release(&self, batches: Vec<BatchId>) {
        self.inbox.release(batches);
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.inbox.close();
        self.app.shared.close_group();
    }
}
