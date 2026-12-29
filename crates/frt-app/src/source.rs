//! The rows of a live query as views read them: with staged changes on top.

use std::collections::HashMap;
use std::sync::Arc;

use arrow_array::{BooleanArray, Int64Array, RecordBatch};
use fdb_query::exec::batch::ExecBatch;
use fdb_query::local::{LocalLimits, LocalTable, LocalView};
use fdb_query::types::{DataType, OrdValue, Value};

use crate::bundle::{Bundle, BundleError, Change, ChangeSummary, Version};
use crate::local::{DEFAULT_MEMORY_BYTES, ViewError};
use crate::overlay::{RowId, StageOverlay, StagedRow, change};
use crate::query::{KeyPart, LiveQuery, StagedColumns};
use crate::table::LiveTable;

/// What has happened to the rows that a view reads.
#[derive(Debug, Clone)]
pub(crate) enum InputChange {
    /// Added and removed rows. Each removed one was there before.
    Rows(Vec<ExecBatch>),
    /// Everything has to be read again.
    Replaced,
}

impl InputChange {
    pub(crate) const NOTHING: Self = Self::Rows(Vec::new());
}

/// What a staged change means for the row with a key of the query.
#[derive(Debug, Clone)]
enum Edit {
    /// The row is this one, or gone.
    Is(Option<RecordBatch>),
    /// The saved row with other values. Without a saved row, there is none.
    Changed {
        set: Vec<(usize, Value)>,
        add: Vec<(usize, i64)>,
    },
}

type Edits<S> = HashMap<<S as crate::Row>::Key, Edit>;

/// A live query that views read.
///
/// The [`table`](ViewSource::table) has the saved rows. Staged changes lie on top of them, only for
/// the views:
///
/// - A changed row has its new values, and stays in the list even if `WHERE` no longer applies to it,
///   as on the screen. Computed columns stay as they are.
/// - A new row is in the list if `WHERE` applies to it.
/// - A deleted row is gone.
///
/// This works for a list whose rows say which row of the table they are, so not for a total or a
/// join. See [`QueryInfo::staged`](crate::QueryInfo::staged).
pub struct ViewSource<S: LiveQuery> {
    query: S,
    table: LiveTable<S>,
    edits: Edits<S>,
    /// For each key with an edit, the row that the views know.
    shown: HashMap<S::Key, Option<RecordBatch>>,
}

/// What an update did to a source.
#[derive(Debug, Clone)]
pub struct SourceReport<K> {
    /// What the bundle has changed, without staged changes. `None` if there was none.
    pub saved: Option<Result<ChangeSummary<K>, BundleError>>,
    /// Why new staged changes could not be computed. The views still show the ones before.
    pub staged: Option<ViewError>,
}

impl<S: LiveQuery> ViewSource<S> {
    pub(crate) fn new(query: S) -> Self {
        Self {
            query,
            table: LiveTable::new(),
            edits: HashMap::new(),
            shown: HashMap::new(),
        }
    }

    pub fn query(&self) -> &S {
        &self.query
    }

    /// The saved rows.
    pub fn table(&self) -> &LiveTable<S> {
        &self.table
    }

    pub(crate) fn table_mut(&mut self) -> &mut LiveTable<S> {
        &mut self.table
    }

    pub(crate) fn set_query(&mut self, query: S) {
        self.query = query;
    }

    /// Whether it has the rows of its version. Otherwise it waits for a snapshot.
    pub(crate) fn is_ready(&self) -> bool {
        !self.table.needs_snapshot()
    }

    /// Apply a bundle and new staged changes at once, so that a commit and the end of its staging
    /// area cancel out.
    pub(crate) fn update(
        &mut self,
        version: Version,
        bundle: Option<Bundle>,
        staged: Option<&StageOverlay>,
    ) -> (InputChange, SourceReport<S::Key>) {
        let mut report = SourceReport {
            saved: None,
            staged: None,
        };
        if bundle.is_none() && self.is_ready() {
            // Nothing has changed since.
            let change = Change::Delta(Vec::new());
            _ = self.table.apply_bundle(Bundle { version, change });
        }
        let change = self.try_update(bundle, staged, &mut report);
        let change = change.unwrap_or_else(|error| {
            // Rows could not be copied. The views read everything again, without staged changes.
            report.staged = Some(error);
            self.edits.clear();
            self.shown.clear();
            InputChange::Replaced
        });
        (change, report)
    }

    fn try_update(
        &mut self,
        bundle: Option<Bundle>,
        staged: Option<&StageOverlay>,
        report: &mut SourceReport<S::Key>,
    ) -> Result<InputChange, ViewError> {
        if let Some(staged) = staged {
            match self.edits(staged) {
                Ok(edits) => self.edits = edits,
                Err(error) => report.staged = Some(error),
            }
        }
        // What the views know about all rows with an edit, now or before.
        let mut before = std::mem::take(&mut self.shown);
        for key in self.edits.keys() {
            if !before.contains_key(key) {
                before.insert(key.clone(), self.table.copy_row(key)?);
            }
        }
        let mut batches = Vec::new();
        if let Some(bundle) = bundle {
            if let Change::Delta(rows) = &bundle.change {
                batches.extend(rows.iter().cloned());
            }
            let result = self.table.apply_bundle(bundle);
            match &result {
                Ok(summary) if summary.replaced => {
                    report.saved = Some(result);
                    self.show()?;
                    return Ok(InputChange::Replaced);
                }
                Ok(_) => {}
                // The rows are still the same.
                Err(_) => batches.clear(),
            }
            report.saved = Some(result);
        }
        self.show()?;
        let mut changes = Vec::new();
        for batch in batches {
            // The store writes over its memory once the table has released it, and a view keeps rows.
            let rows = match batch.id {
                Some(_) => batch.rows.detached()?,
                None => batch.rows,
            };
            let rows = match before.is_empty() {
                true => rows,
                false => {
                    let keep = (0..rows.num_rows())
                        .map(|row| !before.contains_key(&S::key_at(&rows.batch, row)));
                    rows.filter(&BooleanArray::from(keep.collect::<Vec<_>>()))?
                }
            };
            if rows.num_rows() > 0 {
                changes.push(rows);
            }
        }
        let mut parts = Vec::new();
        for (key, old) in before {
            let new = match self.shown.get(&key) {
                Some(row) => row.clone(),
                None => self.table.copy_row(&key)?,
            };
            let is_same = match (&old, &new) {
                (None, None) => true,
                (Some(old), Some(new)) => S::changed_columns(old, 0, new, 0).is_empty(),
                _ => false,
            };
            if is_same {
                continue;
            }
            for (row, weight) in [(old, -1), (new, 1)] {
                if let Some(row) = row {
                    parts.push(ExecBatch::with_weights(
                        row,
                        Int64Array::from(vec![weight]),
                    )?);
                }
            }
        }
        if !parts.is_empty() {
            changes.push(ExecBatch::concat(self.table.schema(), &parts)?);
        }
        Ok(InputChange::Rows(changes))
    }

    /// All rows for a new view.
    pub(crate) fn rows(&self) -> Result<Vec<RecordBatch>, ViewError> {
        let has_edit = |key: &S::Key| self.shown.contains_key(key);
        let mut batches = self.table.own_batches(has_edit, !self.shown.is_empty())?;
        let edited = self.shown.values().flatten().cloned().map(ExecBatch::new);
        let edited: Vec<_> = edited.collect();
        if !edited.is_empty() {
            batches.push(ExecBatch::concat(self.table.schema(), &edited)?.batch);
        }
        Ok(batches)
    }

    /// Compute the rows with an edit from what is saved now.
    fn show(&mut self) -> Result<(), ViewError> {
        let mut shown = HashMap::with_capacity(self.edits.len());
        for (key, edit) in &self.edits {
            let row = match edit {
                Edit::Is(row) => row.clone(),
                Edit::Changed { set, add } => match self.table.copy_row(key)? {
                    Some(row) => Some(self.changed(row, set, add)?),
                    None => None,
                },
            };
            shown.insert(key.clone(), row);
        }
        self.shown = shown;
        Ok(())
    }

    fn changed(
        &self,
        row: RecordBatch,
        set: &[(usize, Value)],
        add: &[(usize, i64)],
    ) -> Result<RecordBatch, ViewError> {
        let mut rows = Vec::new();
        ExecBatch::new(row).append_rows(&mut rows)?;
        let columns = S::INFO.staged.map_or(&[][..], |staged| staged.columns);
        for row in &mut rows {
            // A query can have the same column twice.
            for (place, origin) in columns.iter().enumerate() {
                let place = |column| (*origin == Some(column)).then_some(place);
                change(set, add, place, row);
            }
        }
        self.fitting(self.result().batch(rows)?)
    }

    /// The same rows with the names and `NULL` of the table, so that they can be put together.
    fn fitting(&self, rows: RecordBatch) -> Result<RecordBatch, ViewError> {
        let columns = rows.columns().to_vec();
        let rows = RecordBatch::try_new(Arc::clone(self.table.schema()), columns);
        Ok(rows.map_err(|error| BundleError::Columns(error.to_string()))?)
    }

    /// The columns of the query.
    fn result(&self) -> LocalTable {
        S::INFO.table()
    }

    /// What staged changes of the table mean for the rows of this query.
    fn edits(&self, staged: &StageOverlay) -> Result<Edits<S>, ViewError> {
        let mut edits = HashMap::new();
        let Some(columns) = S::INFO.staged else {
            return Ok(edits);
        };
        let values = self.query.values();
        let mut new = Vec::new();
        for (id, row) in staged.rows(columns.table) {
            let Some(key) = self.key_of(&columns, id, &values)? else {
                continue;
            };
            let edit = match row {
                StagedRow::Inserted(row) => {
                    new.push(row.values().to_vec());
                    // Until it is known whether it belongs into the list.
                    Edit::Is(None)
                }
                StagedRow::Updated { set, add } => Edit::Changed {
                    set: set.clone(),
                    add: add.clone(),
                },
                StagedRow::Deleted => Edit::Is(None),
            };
            edits.insert(key, edit);
        }
        if !new.is_empty() {
            for batch in self.select(new, &values)? {
                for row in 0..batch.num_rows() {
                    let one = ExecBatch::new(batch.slice(row, 1)).detached()?;
                    edits.insert(S::key_at(&batch, row), Edit::Is(Some(one.batch)));
                }
            }
        }
        Ok(edits)
    }

    /// The key that a row of the table has in this query. `None` if the parameters say that it is
    /// another list.
    fn key_of(
        &self,
        columns: &StagedColumns,
        id: &RowId,
        values: &[Value],
    ) -> Result<Option<S::Key>, ViewError> {
        // Only the columns of the key are read.
        let mut row: Vec<_> = S::INFO
            .columns
            .iter()
            .map(|column| any(column.data_type))
            .collect();
        for (part, value) in columns.key.iter().zip(id) {
            match *part {
                KeyPart::Column(column) => row[column] = value.0.clone(),
                KeyPart::Param(no) if OrdValue(values[no].clone()) != *value => return Ok(None),
                KeyPart::Param(_) => {}
            }
        }
        let row = self.result().batch([row])?;
        Ok(Some(S::key_at(&row, 0)))
    }

    /// Run the query over new rows of the table.
    fn select(
        &self,
        rows: Vec<Vec<Value>>,
        values: &[Value],
    ) -> Result<Vec<RecordBatch>, ViewError> {
        let query = S::INFO.bind()?;
        let [table] = &S::INFO.source_tables()[..] else {
            unreachable!("a list has one table");
        };
        let rows = table.batch(rows)?;
        let limits = LocalLimits::memory(DEFAULT_MEMORY_BYTES);
        let view = LocalView::create(&query, values, limits, |_, add| add(rows.clone()))?;
        let batches = view.rows().batches()?;
        let batches = batches.map(|batch| self.fitting(batch?.detached()?.batch));
        batches.collect()
    }
}

/// Some value of a type.
fn any(data_type: DataType) -> Value {
    match data_type {
        DataType::Bool => Value::Bool(false),
        DataType::Int32 => Value::Int32(0),
        DataType::Int64 => Value::Int64(0),
        DataType::UInt64 => Value::UInt64(0),
        DataType::Float32 => Value::Float32(0.0),
        DataType::Float64 => Value::Float64(0.0),
        DataType::Timestamp => Value::Timestamp(0),
        DataType::VarChar => Value::VarChar(String::new()),
        DataType::VarBytes => Value::VarBytes(Vec::new()),
        DataType::List { .. } => unreachable!("arrays are refused by the macro"),
    }
}
