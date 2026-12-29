//! A store in the same process, for tests from end to end. Real apps talk to the store through
//! shared memory.
//!
//! The store has no call that reads one row, so the package has a query for each table that a command
//! reads.

use std::sync::atomic::{AtomicU64, Ordering};

use fdb_query::exec::batch::ExecBatch;
use fdb_query::types::{DataType, Value};
use frt_items::{Database, Place, Query, Row, Sql, Type};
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
use crate::marks::{Numbers, item_type};
use crate::overlay::StagedRow;
use crate::query::{Query as AppQuery, QueryInfo, QueryKind};
use crate::staging::TableInfo;

/// The longest parameter. The store limits a whole batch to less.
const MAX_PARAM_BYTES: u32 = 64 << 20;
/// How much of a result the store may send ahead.
const RESULT_BYTES: u64 = 1 << 20;

/// What an app brings along when it is installed.
#[derive(Debug, Clone, Default)]
pub struct StorePackage {
    /// Those that run once, then the live ones, which also run once here.
    queries: Vec<StoreQuery>,
    live: Vec<StoreQuery>,
    statements: Vec<StoreQuery>,
    numbers: Numbers,
}

fn store_queries(queries: &[Sql]) -> impl Iterator<Item = StoreQuery> {
    queries.iter().map(|query| {
        let params = query.params.iter().map(|ty| match ty {
            Type::Bool => ColumnType::Bool,
            Type::Int32 => ColumnType::Int32,
            Type::Int64 => ColumnType::Int64,
            Type::UInt64 => ColumnType::UInt64,
            Type::Float32 => ColumnType::Float32,
            Type::Float64 => ColumnType::Float64,
            Type::Timestamp => ColumnType::Timestamp,
            Type::Text => ColumnType::Text {
                max_bytes: MAX_PARAM_BYTES,
            },
            Type::Bytes => ColumnType::Bytes {
                max_bytes: MAX_PARAM_BYTES,
            },
        });
        StoreQuery::new(&query.text, &params.collect::<Vec<_>>())
    })
}

impl From<Numbers> for StorePackage {
    fn from(numbers: Numbers) -> Self {
        let all = numbers.all();
        Self {
            queries: store_queries(&all.queries)
                .chain(store_queries(&all.live))
                .collect(),
            live: store_queries(&all.live).collect(),
            statements: store_queries(&all.statements).collect(),
            numbers,
        }
    }
}

impl StorePackage {
    /// Everything that this program says about the database with this id. `schema!` has it in its
    /// constant `SCHEMA`.
    pub fn of_program(schema: &str) -> Self {
        Numbers::of_program(schema).into()
    }

    /// Exactly these queries and statements. `tables` are those that commands read, with all columns.
    pub fn new(tables: &[TableInfo], queries: &[QueryInfo], commands: &[CommandInfo]) -> Self {
        let mut database = Database::default();
        for table in tables {
            let columns = table.columns.iter();
            let names = columns.clone().map(|column| column.name.to_owned());
            let row = Row {
                columns: columns
                    .map(|column| (column.name.to_owned(), item_type(column.data_type)))
                    .collect(),
                key: table.key.to_vec(),
            };
            database.rows.insert(table.name.into(), row);
            let actions = database.tables.entry(table.name.into()).or_default();
            actions.read.extend(names);
        }
        let query = |name: &str, sql: &str, params: &[DataType]| Query {
            sql: Sql {
                text: sql.into(),
                params: params.iter().map(|&ty| item_type(ty)).collect(),
            },
            name: name.into(),
            place: Place {
                file: String::new(),
                line: 0,
            },
        };
        for info in queries {
            let list = match info.kind {
                QueryKind::Live => &mut database.live,
                QueryKind::Single | QueryKind::View => &mut database.queries,
            };
            list.insert(query(info.name, info.sql, info.params));
        }
        for command in commands {
            let statements = command.statements.iter();
            database.statements.extend(
                statements.map(|statement| query(command.name, statement.sql, statement.params)),
            );
        }
        Numbers::from(database).into()
    }

    /// For a [`Remote`](crate::Remote) to the store with this package.
    pub fn numbers(&self) -> &Numbers {
        &self.numbers
    }

    /// For [`Store::install`](frt_store::store::Store::install).
    pub fn for_store(&self) -> Package<'_> {
        Package {
            queries: &self.queries,
            live: &self.live,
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
    pub fn snapshot<Q: AppQuery>(&self, query: &Q) -> Result<(Version, Change), StoreError> {
        let number = match Q::INFO.kind {
            QueryKind::Live => {
                let first = self.numbers.all().queries.len();
                self.numbers.live(&Q::INFO).map(|number| first + number)
            }
            QueryKind::Single | QueryKind::View => self.numbers.query(&Q::INFO),
        };
        let number = number.ok_or(StoreError::NotFound)?;
        let (version, rows) = self.run(number, query.values())?;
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
                    let number = self.numbers.statement(step.statement);
                    store::BatchStep::Sql {
                        statement: number.ok_or(StoreError::NotFound)?,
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
        let (number, columns) = self.numbers.row(table.name).ok_or(StoreError::NotFound)?;
        let (_, batches) = self.run(number, key.to_vec())?;
        table.row(&columns, &batches)
    }

    fn query(
        &self,
        query: &QueryInfo,
        values: Vec<Value>,
    ) -> Result<(Version, Vec<Batch>), StoreError> {
        let number = self.numbers.query(query).ok_or(StoreError::NotFound)?;
        self.run(number, values)
    }

    fn submit(&self, batch: &ChangeBatch) -> Result<Submitted, StoreError> {
        let batch = self.batch(batch)?;
        let number = self.batches.fetch_add(1, Ordering::Relaxed) + 1;
        let answer = self.app.submit(self.session, number, batch);
        Ok(match answer.map_err(error)?.wait().map_err(error)? {
            store::Submitted::Committed { version, .. } => Submitted::Saved(Version(version)),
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
        Ok::<_, StoreError>(places.into_iter().map(name).zip(values).collect())
    };
    let (op, set, add) = match &step.change {
        StagedRow::Inserted(row) => {
            let others = row
                .given()
                .filter(|(column, _)| !step.table.key.contains(column));
            let others: Vec<_> = others
                .map(|(column, value)| (column, value.clone()))
                .collect();
            (Op::Insert, named(&others)?, Vec::new())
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
