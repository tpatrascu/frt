//! What an app gets when it takes the news of its live queries.

use fdb::ExecBatch;

use crate::answer::Answer;
use crate::regions::Stored;

/// A live query of a [`Group`](crate::live::Group). Never used twice in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LiveId(pub u32);

/// Moves all live queries of a group to the same version of the database.
#[derive(Debug, Clone)]
pub struct Bundle<Rows = ExecBatch> {
    pub version: u64,
    /// Sorted by live query. For each, first its snapshot and then its changes. A query without a
    /// part has not changed.
    pub parts: Vec<Part<Rows>>,
}

#[derive(Debug, Clone)]
pub struct Part<Rows = ExecBatch> {
    pub live: LiveId,
    pub change: Change<Rows>,
}

#[derive(Debug, Clone)]
pub enum Change<Rows = ExecBatch> {
    /// All rows. They replace everything that the app has of this query. A row without a weight is
    /// there once.
    Snapshot(Vec<Rows>),
    /// Rows with `1` if they were added and `-1` if they were removed, or more for equal rows.
    Delta(Rows),
    /// The query is over. Its last rows stay valid for the version of the last bundle.
    Ended(Answer),
}

impl<Rows> Bundle<Rows> {
    /// The same bundle with its rows in another form.
    pub fn map<Other>(self, mut form: impl FnMut(LiveId, Rows) -> Other) -> Bundle<Other> {
        let parts = self.parts.into_iter().map(|Part { live, change }| {
            let change = match change {
                Change::Snapshot(rows) => {
                    Change::Snapshot(rows.into_iter().map(|rows| form(live, rows)).collect())
                }
                Change::Delta(rows) => Change::Delta(form(live, rows)),
                Change::Ended(answer) => Change::Ended(answer),
            };
            Part { live, change }
        });
        Bundle {
            version: self.version,
            parts: parts.collect(),
        }
    }
}

impl Bundle<Stored> {
    /// Only for a group whose place is the memory of the store.
    pub(crate) fn in_memory(self) -> Bundle {
        self.map(|_, rows| match rows {
            Stored::Memory(batch) => batch,
            Stored::Region(_) => unreachable!("the group has no regions"),
        })
    }
}
