//! A change batch of an app, and the change of `frt-sync` that it becomes.
//!
//! An app names tables and columns as in the schema. Whatever it cannot read has no name for it.
//! A step can also be a registered SQL statement. It becomes the steps by key that do the same.

use std::collections::BTreeSet;
use std::sync::mpsc::{Receiver, channel};

use frt_sync::apply::Problem;
use frt_sync::change::{Change, MAX_CHANGE_BYTES, Malformed, Op, Step};
use frt_sync::schema::{ColumnNo, Table, TableNo};
use frt_sync::value::{Key, Row, Value, row_bytes};

use crate::answer::Answer;
use crate::grant::{Rights, TableRights};
use crate::schema::StoreSchema;

/// The most rows that a batch of an app can change, also through its statements. Fewer than a change
/// can have, because everybody else waits for the batch: with ten million rows, 10,000 of them took
/// up to a second.
pub const MAX_ROWS: usize = 2_000;

/// The most bytes of the rows that a batch of an app changes, before and after. Only counts the columns
/// that the app sees, because otherwise it could find out how long the others are. One row is always
/// allowed.
pub const MAX_ROW_BYTES: usize = 8_000_000;

/// Steps that are saved completely or not at all. All of them are about the same space.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChangeBatch {
    pub steps: Vec<BatchStep>,
}

/// Later steps see what the earlier ones have done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchStep {
    Row(RowStep),
    /// A registered `INSERT`, `UPDATE` or `DELETE`, by its position in the list.
    Sql {
        statement: usize,
        params: Vec<Value>,
    },
}

/// What happens to one row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowStep {
    pub table: String,
    pub op: Op,
    /// The values of the key, in its order. The first one is the space.
    pub key: Vec<Value>,
    /// New values. Columns that an insert leaves out get their defaults.
    pub set: Vec<(String, Value)>,
    /// Amounts to add to whole numbers.
    pub add: Vec<(String, i64)>,
    /// Values that the row must have before the step.
    pub expect: Vec<(String, Value)>,
}

/// What became of a batch that the store has looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Submitted {
    /// Saved on this device. Every query whose version is at least this one shows it.
    ///
    /// For a repeated batch, the version can be later than the one that it was saved with.
    Committed {
        version: u64,
        /// Its number among the own changes of its space, see
        /// [`SpaceState`](crate::sync::SpaceState). `None` if its statements found nothing to do.
        change: Option<u64>,
    },
    /// The rows are different from what the batch says. Nothing was saved.
    Conflict(Conflict),
    /// The batch cannot be saved as it is, whatever the rows are. Nothing was saved.
    Rejected(Reject),
}

/// What a batch would do now. Nothing was saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Previewed {
    /// All rows that would be different, sorted by table and key.
    Changes(Vec<ChangedRow>),
    Conflict(Conflict),
    Rejected(Reject),
}

/// A row before and after a batch, as far as the app may see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedRow {
    pub table: String,
    pub key: Key,
    pub old: Option<Row>,
    pub new: Option<Row>,
}

/// The first difference that the store has found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub kind: ConflictKind,
    /// The rows as they are now, as far as the app may see them.
    pub rows: Vec<CurrentRow>,
}

/// Steps are counted as in the batch, so for a statement it is always its own number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictKind {
    /// The row to update or delete does not exist.
    Missing { step: usize },
    /// The row to insert exists.
    Exists { step: usize },
    /// The column does not have the value in `expect`.
    NotExpected { step: usize, column: String },
    /// Another row has the same values in these columns, which must be unique together.
    Taken { columns: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentRow {
    pub table: String,
    pub key: Key,
    /// The columns that the app may read, in the order of the schema. `None` if there is no such
    /// row, or the app may not see it.
    pub row: Option<Row>,
}

/// Why a batch cannot be saved. Names only what the app may see or has named itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reject {
    /// The app or the person has no right to do this.
    Denied,
    /// There is nothing to do.
    Empty,
    UnknownTable {
        step: usize,
    },
    UnknownColumn {
        step: usize,
        column: String,
    },
    /// The key has another number of values, or the operation cannot use what the step contains.
    WrongForm {
        step: usize,
    },
    /// The step inserts a row that the batch has deleted before, but the app does not see all of its
    /// columns. The hidden ones would lose their values without anybody noticing. The app can update
    /// the row instead.
    HiddenColumns {
        step: usize,
    },
    /// The step deletes a row that the batch itself has inserted. If a hidden row had the key, the
    /// change would do nothing here and fail on other devices, and saying so would name the key.
    DeletesOwnRow {
        step: usize,
    },
    /// The step is about another space than the first one.
    OtherSpace {
        step: usize,
    },
    WrongType {
        step: usize,
        column: String,
    },
    TooLong {
        step: usize,
        column: String,
    },
    NullNotAllowed {
        step: usize,
        column: String,
    },
    AddToNull {
        step: usize,
        column: String,
    },
    AddOverflow {
        step: usize,
        column: String,
    },
    /// Too many steps, bytes or rows, or too long rows. The app can divide the batch.
    TooLarge,
    /// The batch would have held up everybody else for too long. The app can divide it.
    Timeout,
    /// The app has used up its bytes, or the database has no room. Batches that only delete still
    /// work.
    Full,
    /// The space takes no changes until it is repaired.
    SpaceStopped,
    /// The number is so old that the store no longer knows whether it was saved.
    Forgotten,
}

/// Gives the answer to a batch to whoever waits for it, on the thread that writes. If the store ends
/// before, the answer is `Closed`.
pub(crate) struct Teller<T>(Option<Tell<T>>);

pub(crate) type Tell<T> = Box<dyn FnOnce(Result<T, Answer>) + Send>;

impl<T> Teller<T> {
    pub(crate) fn new(tell: Tell<T>) -> Self {
        Self(Some(tell))
    }

    pub(crate) fn tell(mut self, answer: Result<T, Answer>) {
        if let Some(tell) = self.0.take() {
            tell(answer);
        }
    }
}

impl<T> Drop for Teller<T> {
    fn drop(&mut self) {
        if let Some(tell) = self.0.take() {
            tell(Err(Answer::Closed));
        }
    }
}

/// The answer to a batch on its way.
pub struct Pending<T = Submitted> {
    answer: Receiver<Result<T, Answer>>,
}

impl<T: Send + 'static> Pending<T> {
    pub(crate) fn new() -> (Self, Tell<T>) {
        let (sender, answer) = channel();
        let tell = move |answer| {
            let _ = sender.send(answer);
        };
        (Self { answer }, Box::new(tell))
    }

    /// Wait until the store has looked at the batch.
    ///
    /// After `Closed`, nobody knows whether it was saved. Send it again with the same number.
    pub fn wait(self) -> Result<T, Answer> {
        self.answer.recv().unwrap_or(Err(Answer::Closed))
    }
}

impl From<RowStep> for BatchStep {
    fn from(step: RowStep) -> Self {
        BatchStep::Row(step)
    }
}

impl ConflictKind {
    /// Replace the number of a step by key with that of the step in the batch.
    pub(crate) fn count_from(&mut self, origins: &[usize]) {
        match self {
            ConflictKind::Missing { step }
            | ConflictKind::Exists { step }
            | ConflictKind::NotExpected { step, .. } => *step = origins[*step],
            ConflictKind::Taken { .. } => {}
        }
    }
}

impl Reject {
    /// The same as [`ConflictKind::count_from`].
    pub(crate) fn count_from(&mut self, origins: &[usize]) {
        match self {
            Reject::UnknownTable { step }
            | Reject::UnknownColumn { step, .. }
            | Reject::WrongForm { step }
            | Reject::HiddenColumns { step }
            | Reject::DeletesOwnRow { step }
            | Reject::OtherSpace { step }
            | Reject::WrongType { step, .. }
            | Reject::TooLong { step, .. }
            | Reject::NullNotAllowed { step, .. }
            | Reject::AddToNull { step, .. }
            | Reject::AddOverflow { step, .. } => *step = origins[*step],
            Reject::Denied
            | Reject::Empty
            | Reject::TooLarge
            | Reject::Timeout
            | Reject::Full
            | Reject::SpaceStopped
            | Reject::Forgotten => {}
        }
    }
}

impl ChangeBatch {
    /// Whether it can be small enough at all. Looks only at the numbers, before anything is copied.
    pub(crate) fn is_too_large(&self) -> bool {
        let mut bytes = 0;
        for step in &self.steps {
            let step = match step {
                BatchStep::Row(step) => step,
                BatchStep::Sql { params, .. } => {
                    bytes += row_bytes(params);
                    continue;
                }
            };
            bytes += row_bytes(&step.key);
            for (_, value) in step.set.iter().chain(&step.expect) {
                bytes += match value {
                    Value::Text(text) => text.len(),
                    Value::Bytes(bytes) => bytes.len(),
                    _ => 8,
                };
            }
            bytes += 8 * step.add.len();
        }
        self.steps.len() > MAX_ROWS || bytes > MAX_CHANGE_BYTES
    }
}

/// The space of the first step.
pub(crate) fn first_space(steps: &[RowStep]) -> Option<u64> {
    match steps.first()?.key.first()? {
        Value::UInt64(space) => Some(*space),
        _ => None,
    }
}

/// How much of a batch these steps are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    /// All of it, and the log gets them.
    Whole,
    /// Those before a statement, which has to see what they do. Nobody else ever gets them.
    BeforeSql,
}

/// Replace names by numbers, fill in defaults, and check that the app may do what each step says.
/// Whether the rows are within its rights is not known yet.
pub(crate) fn translate(
    from: &[RowStep],
    part: Part,
    schema: &StoreSchema,
    rights: &Rights,
) -> Result<Change, Reject> {
    let mut steps = Vec::with_capacity(from.len());
    let (mut inserted, mut deleted) = (BTreeSet::new(), BTreeSet::new());
    for (step_no, step) in from.iter().enumerate() {
        let step = step.translate(step_no, schema, rights)?;
        let row = (step.table, step.key.clone());
        // fdb would take this for an update of the visible columns.
        if step.op == Op::Insert && deleted.contains(&row) && !sees_all(schema, rights, &step) {
            return Err(Reject::HiddenColumns { step: step_no });
        }
        match step.op {
            Op::Insert => {
                inserted.insert(row);
            }
            Op::Delete if inserted.contains(&row) => {
                return Err(Reject::DeletesOwnRow { step: step_no });
            }
            Op::Delete => {
                deleted.insert(row);
            }
            Op::Update => {}
        }
        steps.push(step);
    }
    let Some(space) = first_space(from) else {
        // A key that begins with something else has been refused above.
        return Err(Reject::Empty);
    };
    if let Some(step) = (steps.iter()).position(|step| step.key.0[0] != Value::UInt64(space)) {
        return Err(Reject::OtherSpace { step });
    }
    if !rights.has_space(space) {
        return Err(Reject::Denied);
    }
    // Next to a change, a check needs no more than reading. But the log gets whatever is sent, so an app
    // that may change nothing could tell others something with checks alone.
    let may_update = |step: &Step| {
        let allowed = rights.table(step.table);
        allowed.is_some_and(|allowed| !allowed.update.is_empty())
    };
    if part == Part::Whole && steps.iter().all(only_checks) && !steps.iter().all(may_update) {
        return Err(Reject::Denied);
    }
    Change::new(schema.tables(), steps).map_err(|err| match err {
        Malformed::TooLarge | Malformed::TooManySteps => Reject::TooLarge,
        _ => Reject::WrongForm { step: 0 },
    })
}

/// Whether the row stays as it is.
fn only_checks(step: &Step) -> bool {
    step.op == Op::Update && step.set.is_empty() && step.add.is_empty()
}

fn sees_all(schema: &StoreSchema, rights: &Rights, step: &Step) -> bool {
    let columns = (schema.tables().table(step.table)).map(|table| table.columns.len());
    let read = rights.table(step.table).map(|rights| rights.read.len());
    columns == read
}

impl RowStep {
    fn translate(
        &self,
        step: usize,
        schema: &StoreSchema,
        rights: &Rights,
    ) -> Result<Step, Reject> {
        let found = schema
            .tables()
            .tables()
            .find(|(_, table)| table.name == self.table)
            .and_then(|(no, table)| Some((no, table, rights.table(no)?)));
        let (table_no, table, allowed) = found.ok_or(Reject::UnknownTable { step })?;
        let mut set = numbered(step, table, allowed, &self.set)?;
        let add = numbered(step, table, allowed, &self.add)?;
        let expect = numbered(step, table, allowed, &self.expect)?;
        let form = Reject::WrongForm { step };
        if self.key.len() != table.key.len() {
            return Err(form);
        }
        for (&no, value) in table.key.iter().zip(&self.key) {
            if let Err(problem) = frt_sync::apply::check_value(table, no, value) {
                return Err(rejected(step, table, problem).unwrap_or(form));
            }
        }
        // Before looking at any row, so that a right that is missing is not hidden by a change
        // that happens to have no effect here. It could have one on another device.
        let may = match self.op {
            Op::Insert => {
                !allowed.insert.is_empty() && set.iter().all(|(no, _)| allowed.insert.contains(no))
            }
            // Without a new value, it only checks the row, see [`only_checks`].
            Op::Update => {
                let mut changed =
                    (set.iter().map(|(no, _)| no)).chain(add.iter().map(|(no, _)| no));
                changed.all(|no| allowed.update.contains(no))
            }
            Op::Delete => allowed.delete,
        };
        let fits = match self.op {
            Op::Insert => add.is_empty() && expect.is_empty(),
            Op::Update => add
                .iter()
                .all(|(no, _)| !set.iter().any(|(other, _)| other == no)),
            Op::Delete => set.is_empty() && add.is_empty(),
        };
        if !fits {
            return Err(form);
        }
        if !may {
            return Err(Reject::Denied);
        }
        if self.op == Op::Insert {
            fill_in(schema, table_no, &mut set);
        }
        Ok(Step {
            table: table_no,
            key: Key(self.key.clone()),
            op: self.op,
            set,
            add,
            expect,
        })
    }
}

/// The columns with their numbers, sorted. The key cannot be among them.
fn numbered<T: Clone>(
    step: usize,
    table: &Table,
    rights: &TableRights,
    values: &[(String, T)],
) -> Result<Vec<(ColumnNo, T)>, Reject> {
    let mut found = Vec::with_capacity(values.len());
    for (name, value) in values {
        let mut read = rights.read.iter();
        let no = read.find(|no| column_name(table, **no) == *name);
        let Some(&no) = no else {
            let column = name.clone();
            return Err(Reject::UnknownColumn { step, column });
        };
        found.push((no, value.clone()));
    }
    found.sort_by_key(|(no, _)| *no);
    let twice = found.windows(2).any(|pair| pair[0].0 == pair[1].0);
    if twice || found.iter().any(|(no, _)| table.key.contains(no)) {
        return Err(Reject::WrongForm { step });
    }
    Ok(found)
}

/// The defaults of all columns that an insert leaves out, also of those that the app cannot see.
/// Other devices do not know them, so the change must contain them.
fn fill_in(schema: &StoreSchema, table: TableNo, set: &mut Vec<(ColumnNo, Value)>) {
    let from = (table, ColumnNo(0));
    let to = (table, ColumnNo(u16::MAX));
    let is_key = |no| {
        let table = schema.tables().table(table);
        table.is_some_and(|table| table.key.contains(no))
    };
    for ((_, no), default) in schema.defaults().range(from..=to) {
        if !is_key(no)
            && *default != Value::Null
            && let Err(position) = set.binary_search_by_key(no, |(no, _)| *no)
        {
            set.insert(position, (*no, default.clone()));
        }
    }
}

pub(crate) fn column_name(table: &Table, no: ColumnNo) -> &str {
    table.column(no).map_or("", |column| &column.name)
}

/// The reason for a problem that does not depend on the rows, or `None` for a conflict.
pub(crate) fn rejected(step: usize, table: &Table, problem: Problem) -> Option<Reject> {
    let name = |no| column_name(table, no).to_owned();
    Some(match problem {
        Problem::RowMissing | Problem::RowExists | Problem::NotExpected(_) => return None,
        Problem::WrongType(no) => Reject::WrongType {
            step,
            column: name(no),
        },
        Problem::TooLong(no) => Reject::TooLong {
            step,
            column: name(no),
        },
        Problem::NullNotAllowed(no) => Reject::NullNotAllowed {
            step,
            column: name(no),
        },
        Problem::AddToNull(no) => Reject::AddToNull {
            step,
            column: name(no),
        },
        Problem::AddOverflow(no) => Reject::AddOverflow {
            step,
            column: name(no),
        },
    })
}
