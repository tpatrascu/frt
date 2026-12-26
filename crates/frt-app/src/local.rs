//! A view that the app computes itself, and its result.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use arrow_array::RecordBatch;
use fdb_query::error::Error;
use fdb_query::exec::batch::ExecBatch;
use fdb_query::local::{LocalChanges, LocalLimits, LocalQuery, LocalView};

use crate::bundle::{Batch, Bundle, BundleError, Change, ChangeSummary, Version};
use crate::query::ViewQuery;
use crate::table::LiveTable;

/// What a view can use if nothing else is said. Creating one needs about three times as much as the
/// rows that it reads.
pub const DEFAULT_MEMORY_BYTES: usize = 32 << 20;

/// Why a view has no new rows.
#[derive(Debug, Clone)]
pub enum ViewError {
    /// It could not be computed, for example because its memory is used up or it divides by zero.
    Query(Arc<Error>),
    /// Its rows do not fit its declaration. After [`BundleError::DuplicateKey`] the `key:` is wrong,
    /// so the view ends.
    Rows(BundleError),
    /// It was not told where to read these rows, or they are other ones than the macro has seen.
    Input(String),
    /// It has missed a change, and must be [built again](crate::LocalViewSet::rebuild).
    Stale,
    /// Something that it reads waits for a snapshot, or failed itself.
    Waiting,
    /// Its key is wrong, so building it again would not help.
    Ended,
    /// The rows were replaced while it was computed with new parameters.
    Outdated,
    /// The thread for updates failed.
    Worker,
}

impl ViewError {
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Query(error) if matches!(**error, Error::Cancelled))
    }
}

impl fmt::Display for ViewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Query(error) => write!(f, "the view could not be computed: {error}"),
            Self::Rows(error) => write!(f, "the result of the view is wrong: {error}"),
            Self::Input(what) => write!(f, "the view cannot read its rows: {what}"),
            Self::Stale => write!(f, "the view has missed a change and must be built again"),
            Self::Waiting => write!(f, "the view waits for rows that it reads"),
            Self::Ended => write!(f, "the view has ended, because its key is not unique"),
            Self::Outdated => write!(f, "the view was computed from rows that are gone"),
            Self::Worker => write!(f, "the thread for updates failed"),
        }
    }
}

impl std::error::Error for ViewError {}

impl From<Error> for ViewError {
    fn from(error: Error) -> Self {
        Self::Query(Arc::new(error))
    }
}

impl From<BundleError> for ViewError {
    fn from(error: BundleError) -> Self {
        Self::Rows(error)
    }
}

/// The rows of everything that a view reads, by name.
pub(crate) type InputRows = Vec<(String, Vec<RecordBatch>)>;

/// Whether a view follows the rows that it reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewState {
    /// It shows the version of the set.
    Current,
    /// Something that it reads is not there yet. It shows its last rows, and goes on by itself.
    Waiting,
    /// A change failed. It shows its last rows until it is
    /// [built again](crate::LocalViewSet::rebuild).
    Stale,
    /// Two rows had the same key, so the `key:` is wrong.
    Ended,
}

/// A `local_view!` with its rows. A [`LocalViewSet`](crate::LocalViewSet) keeps it up to date.
pub struct LocalViewTable<R: ViewQuery> {
    query: R,
    bound: LocalQuery,
    memory_bytes: usize,
    /// Only while it is current.
    view: Option<LocalView>,
    table: LiveTable<R>,
    state: ViewState,
}

/// A view that was computed from all rows, perhaps on another thread.
pub(crate) struct Built<R: ViewQuery> {
    query: R,
    view: LocalView,
    table: LiveTable<R>,
}

impl<R: ViewQuery> Built<R> {
    pub(crate) fn new(
        query: R,
        bound: &LocalQuery,
        limits: LocalLimits,
        version: Version,
        inputs: &InputRows,
    ) -> Result<Self, ViewError> {
        let view = LocalView::create(bound, &query.values(), limits, |name, add| {
            let input = inputs.iter().find(|(input, _)| input == name);
            let (_, rows) = input.ok_or_else(|| Error::TableNotFound(name.into()))?;
            rows.iter().try_for_each(|batch| add(batch.clone()))
        })?;
        let rows = own_batches(&view.rows())?;
        let mut table = LiveTable::new();
        let change = Change::Snapshot(rows.into_iter().map(Batch::from).collect());
        table.apply_bundle(Bundle { version, change })?;
        Ok(Self { query, view, table })
    }

    /// The changes since the rows were read. Returns those of the result.
    pub(crate) fn apply(
        &mut self,
        version: Version,
        changes: &[(&str, ExecBatch)],
    ) -> Result<(ChangeSummary<R::Key>, Vec<ExecBatch>), ViewError> {
        apply(&mut self.view, &mut self.table, version, changes)
    }
}

/// Copies of all rows. The memory of the changes counts for the view as long as they exist, so they
/// must not be kept.
fn own_batches(changes: &LocalChanges) -> Result<Vec<ExecBatch>, ViewError> {
    let batches = changes.batches()?;
    batches.map(|batch| Ok(batch?.detached()?)).collect()
}

fn apply<R: ViewQuery>(
    view: &mut LocalView,
    table: &mut LiveTable<R>,
    version: Version,
    changes: &[(&str, ExecBatch)],
) -> Result<(ChangeSummary<R::Key>, Vec<ExecBatch>), ViewError> {
    let rows = match changes {
        // Only the version is new.
        [] => Vec::new(),
        changes => own_batches(&view.apply(changes)?)?,
    };
    let change = Change::Delta(rows.iter().cloned().map(Batch::from).collect());
    let summary = table.apply_bundle(Bundle { version, change })?;
    Ok((summary, rows))
}

impl<R: ViewQuery> LocalViewTable<R> {
    pub(crate) fn new(query: R, memory_bytes: usize) -> Result<Self, ViewError> {
        Ok(Self {
            query,
            bound: R::INFO.bind()?,
            memory_bytes,
            view: None,
            table: LiveTable::new(),
            state: ViewState::Waiting,
        })
    }

    /// The parameters of the rows.
    pub fn query(&self) -> &R {
        &self.query
    }

    pub fn state(&self) -> ViewState {
        self.state
    }

    /// The rows. If the view is not [current](ViewState::Current), these are its last ones.
    pub fn table(&self) -> &LiveTable<R> {
        &self.table
    }

    /// The memory that the view needs beside its result.
    pub fn state_bytes(&self) -> usize {
        self.view.as_ref().map_or(0, LocalView::state_bytes)
    }

    /// Whether the view and its rows agree. For tests, because it reads everything.
    pub fn check(&self) -> Result<(), String> {
        self.table.check()?;
        let Some(view) = &self.view else {
            return Ok(());
        };
        let text = |error: Error| error.to_string();
        let mut count = 0;
        // A row that was removed too often is an error here.
        for batch in view.rows().batches().map_err(text)? {
            let batch = batch.map_err(text)?;
            for row in 0..batch.num_rows() {
                count += 1;
                let key = R::key_at(&batch.batch, row);
                let shown = self
                    .table
                    .copy_row(&key)
                    .map_err(|error| error.to_string())?;
                let is_same = shown.is_some_and(|shown| {
                    R::changed_columns(&shown, 0, &batch.batch, row).is_empty()
                });
                let weight = batch.weights_slice().map_or(1, |weights| weights[row]);
                if !is_same || weight != 1 {
                    return Err(format!(
                        "the row {key:?} is not shown, or {weight} times there"
                    ));
                }
            }
        }
        match count == self.table.len() {
            true => Ok(()),
            false => Err(format!("{count} rows, but {} are shown", self.table.len())),
        }
    }

    pub(crate) fn memory_bytes(&self) -> usize {
        self.memory_bytes
    }

    /// For the next time that it is built.
    pub(crate) fn set_query(&mut self, query: R) {
        self.query = query;
    }

    pub(crate) fn build(
        &self,
        query: R,
        version: Version,
        inputs: &InputRows,
    ) -> Result<Built<R>, ViewError> {
        let limits = LocalLimits::memory(self.memory_bytes);
        Built::new(query, &self.bound, limits, version, inputs)
    }

    /// Show a view that was computed from all rows.
    pub(crate) fn show(&mut self, built: Built<R>) -> ChangeSummary<R::Key> {
        self.query = built.query;
        self.view = Some(built.view);
        self.table = built.table;
        self.state = ViewState::Current;
        ChangeSummary {
            version: self.table.version().unwrap_or_default(),
            replaced: true,
            rows: Vec::new(),
        }
    }

    /// Move to the next version. Returns also the changes for views that read this one.
    pub(crate) fn apply(
        &mut self,
        version: Version,
        changes: &[(&str, ExecBatch)],
    ) -> Result<(ChangeSummary<R::Key>, Vec<ExecBatch>), ViewError> {
        let Some(view) = &mut self.view else {
            return Err(ViewError::Stale);
        };
        let result = apply(view, &mut self.table, version, changes);
        if let Err(error) = &result {
            self.fail(error);
        }
        result
    }

    /// It has missed something. The rows stay as they are.
    pub(crate) fn fail(&mut self, error: &ViewError) {
        self.view = None;
        self.state = match error {
            ViewError::Waiting => ViewState::Waiting,
            ViewError::Rows(BundleError::DuplicateKey { .. }) => ViewState::Ended,
            _ => ViewState::Stale,
        };
    }
}

impl<R: ViewQuery> fmt::Debug for LocalViewTable<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalViewTable")
            .field("name", &R::INFO.name)
            .field("state", &self.state)
            .field("table", &self.table)
            .finish_non_exhaustive()
    }
}

/// A flag that ends the computation of a view on another thread.
pub(crate) type Cancel = Arc<AtomicBool>;
