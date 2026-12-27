//! What an app gets when it takes the news of its live queries.

use fdb::ExecBatch;

use crate::answer::Answer;

/// A live query of a [`Group`](crate::live::Group). Never used twice in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LiveId(pub u32);

/// Moves all live queries of a group to the same version of the database.
#[derive(Debug, Clone)]
pub struct Bundle {
    pub version: u64,
    /// Sorted by live query. For each, first its snapshot and then its changes. A query without a
    /// part has not changed.
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone)]
pub struct Part {
    pub live: LiveId,
    pub change: Change,
}

#[derive(Debug, Clone)]
pub enum Change {
    /// All rows. They replace everything that the app has of this query. A row without a weight is
    /// there once.
    Snapshot(Vec<ExecBatch>),
    /// Rows with `1` if they were added and `-1` if they were removed, or more for equal rows.
    Delta(ExecBatch),
    /// The query is over. Its last rows stay valid for the version of the last bundle.
    Ended(Answer),
}
