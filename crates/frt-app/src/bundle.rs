//! What a live query sends.

use std::fmt;

use arrow_array::RecordBatch;
use fdb_query::exec::batch::ExecBatch;

use crate::row::ColumnMask;

/// A state of the database. A later one has a higher number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Version(pub u64);

/// The number of a batch in memory that the store shares with the app. The store uses the memory
/// again after the app has [released](crate::LiveTable::take_released) the batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BatchId(pub u64);

/// Rows, each with a weight: `1` for an added one and `-1` for a removed one. Without weights, all
/// are added.
#[derive(Debug, Clone)]
pub struct Batch {
    /// `None` if nobody waits for this memory.
    pub id: Option<BatchId>,
    pub rows: ExecBatch,
}

impl Batch {
    pub fn shared(id: BatchId, rows: ExecBatch) -> Self {
        Self { id: Some(id), rows }
    }
}

impl From<ExecBatch> for Batch {
    fn from(rows: ExecBatch) -> Self {
        Self { id: None, rows }
    }
}

impl From<RecordBatch> for Batch {
    fn from(rows: RecordBatch) -> Self {
        ExecBatch::new(rows).into()
    }
}

/// How one live query has moved to a version.
#[derive(Debug, Clone)]
pub struct Bundle {
    pub version: Version,
    pub change: Change,
}

/// The batches of one change belong together, and their order does not matter.
#[derive(Debug, Clone)]
pub enum Change {
    /// All rows.
    Snapshot(Vec<Batch>),
    /// What was added and removed since the last bundle.
    Delta(Vec<Batch>),
    /// Too many changes have waited. The rows are gone, and a snapshot follows.
    Reset,
}

/// More changed rows than this take longer than a frame can wait for.
pub const BACKGROUND_CHANGED_ROWS: usize = 1_000;
/// The same for all rows of a snapshot.
pub const BACKGROUND_SNAPSHOT_ROWS: usize = 10_000;

impl Bundle {
    pub fn snapshot(version: Version, rows: impl Into<Batch>) -> Self {
        Self {
            version,
            change: Change::Snapshot(vec![rows.into()]),
        }
    }

    pub fn delta(version: Version, rows: impl Into<Batch>) -> Self {
        Self {
            version,
            change: Change::Delta(vec![rows.into()]),
        }
    }

    pub fn reset(version: Version) -> Self {
        Self {
            version,
            change: Change::Reset,
        }
    }

    /// Whether a [second thread](crate::LiveTable::prepare_update) should apply it.
    pub fn is_large(&self) -> bool {
        match &self.change {
            Change::Snapshot(batches) => {
                let rows = batches.iter().map(|batch| batch.rows.num_rows());
                rows.sum::<usize>() > BACKGROUND_SNAPSHOT_ROWS
            }
            Change::Delta(batches) => {
                // An updated row is there twice, with both weights.
                let (mut added, mut removed) = (0, 0);
                for batch in batches {
                    match batch.rows.weights_slice() {
                        None => added += batch.rows.num_rows(),
                        Some(weights) => {
                            added += weights.iter().filter(|&&weight| weight > 0).count();
                            removed += weights.iter().filter(|&&weight| weight < 0).count();
                        }
                    }
                }
                added.max(removed) > BACKGROUND_CHANGED_ROWS
            }
            Change::Reset => false,
        }
    }
}

/// How a bundle has changed one row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangedRow<K> {
    Inserted {
        key: K,
    },
    /// At least one column has another value.
    Updated {
        key: K,
        columns: ColumnMask,
    },
    Removed {
        key: K,
    },
}

impl<K> ChangedRow<K> {
    pub fn key(&self) -> &K {
        match self {
            Self::Inserted { key } | Self::Updated { key, .. } | Self::Removed { key } => key,
        }
    }
}

/// What a bundle has changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeSummary<K> {
    pub version: Version,
    /// All rows were replaced, by a snapshot or a reset. Then `rows` is empty, and everything on the
    /// screen has to be compared.
    pub replaced: bool,
    /// Each key at most once.
    pub rows: Vec<ChangedRow<K>>,
}

/// Why a bundle was not applied. The table still shows the rows from before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleError {
    /// The rows have other columns than the query.
    Columns(String),
    /// A row was removed that the table does not have, or has with other values.
    UnknownRow { key: String },
    /// Two rows have the same key.
    DuplicateKey { key: String },
    /// Changes need a snapshot first: at the beginning, after a reset, and after an error.
    NeedsSnapshot,
    /// The table already shows a later version.
    OldVersion { shown: Version, got: Version },
    /// A [preparation](crate::LiveTable::prepare_update) is not committed yet.
    Preparing,
    /// The table has other rows than when this update was prepared, or it is another table.
    Outdated,
    /// The thread for preparations failed.
    Worker(String),
    /// Rows could not be copied.
    Copy(String),
}

impl fmt::Display for BundleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Columns(what) => write!(f, "the rows do not fit the query: {what}"),
            Self::UnknownRow { key } => {
                write!(f, "a removed row is not in the table: {key}")
            }
            Self::DuplicateKey { key } => write!(f, "two rows have the key {key}"),
            Self::NeedsSnapshot => write!(f, "the table needs a snapshot before changes"),
            Self::OldVersion { shown, got } => write!(
                f,
                "the table shows version {} and got changes of version {}",
                shown.0, got.0
            ),
            Self::Preparing => write!(f, "the table still waits for a prepared update"),
            Self::Outdated => write!(f, "the update was prepared for other rows"),
            Self::Worker(what) => write!(f, "the thread for updates failed: {what}"),
            Self::Copy(what) => write!(f, "rows could not be copied: {what}"),
        }
    }
}

impl std::error::Error for BundleError {}
