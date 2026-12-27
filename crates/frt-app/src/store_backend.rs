//! A store in the same process, for tests from end to end. Real apps talk to the store through
//! shared memory.
//!
//! The store has no call that reads one row, so the package gets one query for each table.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use fdb_query::exec::batch::ExecBatch;
use fdb_query::types::{DataType, Value};
use frt_store::answer::Answer;
use frt_store::app::{App, Package, Query as StoreQuery};
use frt_store::batch as store;
use frt_sync::change::Op;
use frt_sync::schema::ColumnType;
use frt_sync::tx_fdb::{row_from_fdb, to_fdb};
use frt_sync::value::Value as StoreValue;

use crate::backend::{
    Backend, ChangeBatch, Conflict, ConflictKind, CurrentRow, Previewed, PreviewedRow, Reason,
    Rejected, RowStep, Step, StoreError, Submitted,
};
use crate::bundle::{Batch, Change, Version};
use crate::command::CommandInfo;
use crate::overlay::StagedRow;
use crate::query::{Query, QueryInfo};
use crate::staging::TableInfo;

/// The longest parameter. The store limits a whole batch to less.
const MAX_PARAM_BYTES: u32 = 64 << 20;
/// How much of a result the store may send ahead.
const RESULT_BYTES: u64 = 1 << 20;

/// What an app brings along when it is installed.
#[derive(Debug, Clone, Default)]
pub struct StorePackage {
    /// First one for each table, then those of the app.
    queries: Vec<StoreQuery>,
    statements: Vec<StoreQuery>,
    numbers: Numbers,
}

/// The store knows everything only by its position.
#[derive(Debug, Clone, Default)]
struct Numbers {
    tables: HashMap<&'static str, usize>,
    queries: HashMap<&'static str, usize>,
    statements: HashMap<&'static str, usize>,
}

fn column_type(data_type: DataType) -> ColumnType {
    let max_bytes = MAX_PARAM_BYTES;
    match data_type {
        DataType::Bool => ColumnType::Bool,
        DataType::Int32 => ColumnType::Int32,
        DataType::Int64 => ColumnType::Int64,
        DataType::UInt64 => ColumnType::UInt64,
        DataType::Float32 => ColumnType::Float32,
        DataType::Float64 => ColumnType::Float64,
        DataType::Timestamp => ColumnType::Timestamp,
        DataType::VarChar => ColumnType::Text { max_bytes },
        DataType::VarBytes => ColumnType::Bytes { max_bytes },
        DataType::List { .. } => unreachable!("arrays are refused by the macros"),
    }
}

fn store_query(sql: &str, params: &[DataType]) -> StoreQuery {
    let params: Vec<_> = params.iter().map(|ty| column_type(*ty)).collect();
    StoreQuery::new(sql, &params)
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Finds a row by its key.
fn lookup(table: &TableInfo) -> StoreQuery {
    let columns = table.columns.iter().map(|column| quoted(column.name));
    let columns = columns.collect::<Vec<_>>().join(", ");
    let key = table.key.iter().map(|&no| &table.columns[no]);
    let conditions = (key.clone().enumerate())
        .map(|(no, column)| format!("{} = ${}", quoted(column.name), no + 1));
    let conditions = conditions.collect::<Vec<_>>().join(" AND ");
    let sql = format!(
        "SELECT {columns} FROM {} WHERE {conditions}",
        quoted(table.name)
    );
    store_query(
        &sql,
        &key.map(|column| column.data_type).collect::<Vec<_>>(),
    )
}

impl StorePackage {
    /// `tables` are those that commands read or change.
    pub fn new(tables: &[TableInfo], queries: &[QueryInfo], commands: &[CommandInfo]) -> Self {
        let mut package = Self::default();
        for table in tables {
            package
                .numbers
                .tables
                .insert(table.name, package.queries.len());
            package.queries.push(lookup(table));
        }
        for query in queries {
            package
                .numbers
                .queries
                .insert(query.sql, package.queries.len());
            package.queries.push(store_query(query.sql, query.params));
        }
        for statement in commands.iter().flat_map(|command| command.statements) {
            // Several commands can have the same one. The types of its values are the same too,
            // because they follow from the columns.
            let known = package.statements.len();
            let number = package.numbers.statements.entry(statement.sql);
            if *number.or_insert(known) == known {
                let statement = store_query(statement.sql, statement.params);
                package.statements.push(statement);
            }
        }
        package
    }

    /// For [`Store::install`](frt_store::store::Store::install).
    pub fn for_store(&self) -> Package<'_> {
        Package {
            queries: &self.queries,
            statements: &self.statements,
            ..Package::default()
        }
    }
}

/// An app that was installed with a [`StorePackage`].
pub struct StoreBackend {
    app: App,
    numbers: Numbers,
    session: u64,
    batches: AtomicU64,
}

impl StoreBackend {
    /// `session` must be another number for each start of the app, usually a random one.
    pub fn new(app: App, package: StorePackage, session: u64) -> Self {
        Self {
            app,
            numbers: package.numbers,
            session,
            batches: AtomicU64::new(0),
        }
    }

    /// Run a query once. Its result fits a [`LiveTable`](crate::LiveTable) or a
    /// [`LocalViewSet`](crate::LocalViewSet) as a snapshot.
    pub fn snapshot<Q: Query>(&self, query: &Q) -> Result<(Version, Change), StoreError> {
        let number = self.numbers.queries.get(Q::INFO.sql);
        let number = number.ok_or(StoreError::NotFound)?;
        let (version, rows) = self.run(*number, query.values())?;
        Ok((version, Change::Snapshot(rows)))
    }

    fn run(&self, number: usize, params: Vec<Value>) -> Result<(Version, Vec<Batch>), StoreError> {
        let params = store_values(params)?;
        let mut rows = self
            .app
            .query(number, &params, RESULT_BYTES)
            .map_err(error)?;
        let mut batches = Vec::new();
        while let Some(batch) = rows.next_batch() {
            let batch: ExecBatch = batch.map_err(error)?;
            rows.allow(RESULT_BYTES);
            batches.push(batch.into());
        }
        Ok((Version(rows.version().unwrap_or_default()), batches))
    }

    fn batch(&self, batch: &ChangeBatch) -> Result<store::ChangeBatch, StoreError> {
        let steps = batch.steps.iter().map(|step| {
            Ok(match step {
                Step::Row(step) => row_step(step)?.into(),
                Step::Sql(step) => {
                    let number = self.numbers.statements.get(step.statement.sql);
                    store::BatchStep::Sql {
                        statement: *number.ok_or(StoreError::NotFound)?,
                        params: store_values(step.values.clone())?,
                    }
                }
            })
        });
        let steps = steps.collect::<Result<_, StoreError>>()?;
        Ok(store::ChangeBatch { steps })
    }
}

impl Backend for StoreBackend {
    fn get(
        &self,
        table: &'static TableInfo,
        key: &[Value],
    ) -> Result<Option<Vec<Value>>, StoreError> {
        let number = self.numbers.tables.get(table.name);
        let number = number.ok_or(StoreError::NotFound)?;
        let (_, batches) = self.run(*number, key.to_vec())?;
        let mut rows = Vec::new();
        for batch in batches {
            let read = batch.rows.append_rows(&mut rows);
            read.map_err(|_| StoreError::Internal)?;
        }
        Ok(rows.pop())
    }

    fn submit(&self, batch: &ChangeBatch) -> Result<Submitted, StoreError> {
        let batch = self.batch(batch)?;
        let number = self.batches.fetch_add(1, Ordering::Relaxed) + 1;
        let answer = self.app.submit(self.session, number, batch);
        Ok(match answer.map_err(error)?.wait().map_err(error)? {
            store::Submitted::Committed { version } => Submitted::Saved(Version(version)),
            store::Submitted::Conflict(found) => Submitted::Conflict(conflict(found)),
            store::Submitted::Rejected(reason) => Submitted::Rejected(rejected(reason)),
        })
    }

    fn preview(&self, batch: &ChangeBatch) -> Result<Previewed, StoreError> {
        let answer = self.app.preview(self.batch(batch)?).map_err(error)?;
        Ok(match answer.wait().map_err(error)? {
            store::Previewed::Changes(rows) => {
                let rows = rows.into_iter().map(|row| PreviewedRow {
                    table: row.table,
                    key: values(&row.key.0),
                    old: row.old.as_deref().map(values),
                    new: row.new.as_deref().map(values),
                });
                Previewed::Changes(rows.collect())
            }
            store::Previewed::Conflict(found) => Previewed::Conflict(conflict(found)),
            store::Previewed::Rejected(reason) => Previewed::Rejected(rejected(reason)),
        })
    }
}

fn store_values(values: Vec<Value>) -> Result<Vec<StoreValue>, StoreError> {
    row_from_fdb(values).map_err(|_| StoreError::Invalid)
}

fn values(values: &[StoreValue]) -> Vec<Value> {
    values.iter().map(to_fdb).collect()
}

fn row_step(step: &RowStep) -> Result<store::RowStep, StoreError> {
    let name = |column: usize| step.table.columns[column].name.to_owned();
    let named = |columns: &[(usize, Value)]| {
        let (places, values): (Vec<_>, Vec<_>) = columns.iter().cloned().unzip();
        let values = store_values(values)?;
        Ok(places.into_iter().map(name).zip(values).collect())
    };
    let (op, set, add) = match &step.change {
        StagedRow::Inserted(row) => {
            let row = row.iter().cloned().enumerate();
            let others = row.filter(|(column, _)| !step.table.key.contains(column));
            (Op::Insert, named(&others.collect::<Vec<_>>())?, Vec::new())
        }
        StagedRow::Updated { set, add } => {
            let add = add.iter().map(|(column, amount)| (name(*column), *amount));
            (Op::Update, named(set)?, add.collect())
        }
        StagedRow::Deleted => (Op::Delete, Vec::new(), Vec::new()),
    };
    Ok(store::RowStep {
        table: step.table.name.into(),
        op,
        key: store_values(step.key.clone())?,
        set,
        add,
        expect: named(&step.expect)?,
    })
}

fn conflict(found: store::Conflict) -> Conflict {
    let kind = match found.kind {
        store::ConflictKind::Missing { .. } => ConflictKind::Missing,
        store::ConflictKind::Exists { .. } => ConflictKind::Exists,
        store::ConflictKind::NotExpected { column, .. } => ConflictKind::Changed { column },
        store::ConflictKind::Taken { columns } => ConflictKind::Taken { columns },
    };
    let rows = found.rows.into_iter().map(|row| CurrentRow {
        table: row.table,
        key: values(&row.key.0),
        row: row.row.as_deref().map(values),
    });
    Conflict {
        kind,
        rows: rows.collect(),
    }
}

/// There is no wildcard, so that somebody decides about each new reason of the store.
fn rejected(reason: store::Reject) -> Rejected {
    use store::Reject;
    let (reason, column) = match reason {
        Reject::Denied => (Reason::Denied, None),
        Reject::UnknownTable { .. } => (Reason::Unknown, None),
        Reject::UnknownColumn { column, .. } => (Reason::Unknown, Some(column)),
        Reject::Empty
        | Reject::WrongForm { .. }
        | Reject::HiddenColumns { .. }
        | Reject::DeletesOwnRow { .. }
        | Reject::OtherSpace { .. } => (Reason::Invalid, None),
        Reject::WrongType { column, .. } => (Reason::WrongType, Some(column)),
        Reject::TooLong { column, .. } => (Reason::TooLong, Some(column)),
        Reject::NullNotAllowed { column, .. } => (Reason::NullNotAllowed, Some(column)),
        Reject::AddToNull { column, .. } | Reject::AddOverflow { column, .. } => {
            (Reason::CannotAdd, Some(column))
        }
        Reject::TooLarge => (Reason::TooLarge, None),
        Reject::Timeout => (Reason::Timeout, None),
        Reject::Full => (Reason::Full, None),
        Reject::SpaceStopped => (Reason::SpaceStopped, None),
        Reject::Forgotten => (Reason::Forgotten, None),
    };
    Rejected { reason, column }
}

fn error(answer: Answer) -> StoreError {
    match answer {
        Answer::Denied | Answer::Revoked => StoreError::Denied,
        Answer::NotFound => StoreError::NotFound,
        // Only calls that are not used here answer with a conflict of this kind.
        Answer::Invalid | Answer::Conflict => StoreError::Invalid,
        Answer::Busy => StoreError::Busy,
        Answer::TooLarge => StoreError::TooLarge,
        Answer::Timeout => StoreError::Timeout,
        Answer::Closed => StoreError::Closed,
        Answer::Internal => StoreError::Internal,
    }
}
