//! Apply one change to rows.

use std::collections::BTreeMap;

use crate::change::{Change, Op, Step};
use crate::errors::Result;
use crate::rows::Rows;
use crate::schema::{Column, ColumnNo, ColumnType, IndexNo, Schema, Table, TableNo};
use crate::tx::{RowChange, Tx};
use crate::value::{Key, Row, Value, row_bytes};

/// What a change did. It depends only on the change and the rows, so all devices agree on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The rows that are different now, sorted by table and key.
    Applied(Vec<RowChange>),
    /// Nothing has changed.
    DoesNotApply(Reason),
}

/// The first reason why a change does not apply.
///
/// Steps are checked in their order. Within a step, the order is: the values of the key, whether
/// the row exists, `expect`, `set`, `add`, each by column. An insert is also checked for the columns
/// that it leaves out. The size of the rows is checked after each step. Unique values come after the
/// last one, in the order of the indexes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The step cannot be done. Steps count from 0.
    Step { step: usize, problem: Problem },
    /// With this step, the rows of the change are larger than the
    /// [limit](crate::schema::MAX_CHANGE_ROW_BYTES). Never the first step, so that every row can
    /// still be changed on its own.
    RowsTooLarge { step: usize },
    /// Another row has the same values in this index.
    UniqueTaken(IndexNo),
    /// The step is about a row of another space. Comes before all other reasons, see
    /// [`ordered`](crate::ordered).
    OtherSpace { step: usize },
    /// The author's device or person is not allowed to write to this space.
    NotAllowed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// The row to update or delete does not exist.
    RowMissing,
    /// The row to insert exists.
    RowExists,
    /// The column does not have the value in `expect`. A value of another type never matches.
    NotExpected(ColumnNo),
    /// The value has another type than the column, or `add` meets a column without whole numbers.
    WrongType(ColumnNo),
    TooLong(ColumnNo),
    NullNotAllowed(ColumnNo),
    AddToNull(ColumnNo),
    AddOverflow(ColumnNo),
}

/// Why an own change has not applied at its final place, for whoever has made it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    pub reason: Reason,
    /// Of the step or index in `reason`.
    pub table: Option<TableNo>,
}

impl Refusal {
    pub fn new(schema: &Schema, change: &Change, reason: Reason) -> Self {
        let table = match reason {
            Reason::Step { step, .. }
            | Reason::RowsTooLarge { step }
            | Reason::OtherSpace { step } => change.steps().get(step).map(|step| step.table),
            Reason::UniqueTaken(index) => schema.index(index).map(|index| index.table),
            Reason::NotAllowed => None,
        };
        Self { reason, table }
    }

    /// `kind | problem | column or index, u16 | table, u16 | step, u32`, all numbers little-endian.
    pub fn encode(&self) -> [u8; Self::ENCODED_LEN] {
        let (kind, problem, no, step) = match self.reason {
            Reason::Step { step, problem } => {
                let (problem, column) = match problem {
                    Problem::RowMissing => (0, ColumnNo(0)),
                    Problem::RowExists => (1, ColumnNo(0)),
                    Problem::NotExpected(no) => (2, no),
                    Problem::WrongType(no) => (3, no),
                    Problem::TooLong(no) => (4, no),
                    Problem::NullNotAllowed(no) => (5, no),
                    Problem::AddToNull(no) => (6, no),
                    Problem::AddOverflow(no) => (7, no),
                };
                (0, problem, column.0, step)
            }
            Reason::RowsTooLarge { step } => (1, 0, 0, step),
            Reason::UniqueTaken(index) => (2, 0, index.0, 0),
            Reason::OtherSpace { step } => (3, 0, 0, step),
            Reason::NotAllowed => (4, 0, 0, 0),
        };
        let table = self.table.map_or(NO_TABLE, |table| table.0);
        let mut bytes = [0; Self::ENCODED_LEN];
        bytes[0] = kind;
        bytes[1] = problem;
        bytes[2..4].copy_from_slice(&no.to_le_bytes());
        bytes[4..6].copy_from_slice(&table.to_le_bytes());
        // A change never has more steps.
        bytes[6..].copy_from_slice(&u32::try_from(step).unwrap_or(u32::MAX).to_le_bytes());
        bytes
    }

    pub const ENCODED_LEN: usize = 10;

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let [kind, problem, n0, n1, t0, t1, s0, s1, s2, s3] = *bytes else {
            return None;
        };
        let (no, table) = (u16::from_le_bytes([n0, n1]), u16::from_le_bytes([t0, t1]));
        let step = u32::from_le_bytes([s0, s1, s2, s3]) as usize;
        let column = ColumnNo(no);
        let reason = match kind {
            0 => Reason::Step {
                step,
                problem: match problem {
                    0 => Problem::RowMissing,
                    1 => Problem::RowExists,
                    2 => Problem::NotExpected(column),
                    3 => Problem::WrongType(column),
                    4 => Problem::TooLong(column),
                    5 => Problem::NullNotAllowed(column),
                    6 => Problem::AddToNull(column),
                    7 => Problem::AddOverflow(column),
                    _ => return None,
                },
            },
            1 => Reason::RowsTooLarge { step },
            2 => Reason::UniqueTaken(IndexNo(no)),
            3 => Reason::OtherSpace { step },
            4 => Reason::NotAllowed,
            _ => return None,
        };
        let refusal = Self {
            reason,
            table: (table != NO_TABLE).then_some(TableNo(table)),
        };
        // Whatever does not belong to the reason must be zero.
        (refusal.encode() == *bytes).then_some(refusal)
    }
}

/// No schema has so many tables.
const NO_TABLE: u16 = u16::MAX;

/// The rows that a change has written so far. `None` stands for a deleted row.
type Layer = BTreeMap<TableNo, BTreeMap<Key, Option<Row>>>;

/// Apply all steps of a change, or none.
///
/// An error is a failure of this device or a mistake in the code. Then `rows` has not changed
/// either, and nothing may be recorded about the change.
///
/// # Panics
///
/// If the change was made for another schema than that of `rows`.
pub fn apply_change<T: Tx>(rows: &mut Rows<'_, T>, change: &Change) -> Result<Outcome> {
    let layer = match apply_steps(rows, change)? {
        Ok(layer) => layer,
        Err(reason) => return Ok(Outcome::DoesNotApply(reason)),
    };
    if let Some(index) = find_taken(rows, &layer)? {
        return Ok(Outcome::DoesNotApply(Reason::UniqueTaken(index)));
    }
    let effect = effect_of(rows, layer)?;
    rows.replace(&effect)?;
    Ok(Outcome::Applied(effect))
}

/// What a change would do if there were no unique indexes. `rows` stays as it is.
///
/// Whoever asks may have to know this before learning that a value is taken.
pub fn effect_without_unique<T: Tx>(
    rows: &mut Rows<'_, T>,
    change: &Change,
) -> Result<std::result::Result<Vec<RowChange>, Reason>> {
    match apply_steps(rows, change)? {
        Ok(layer) => effect_of(rows, layer).map(Ok),
        Err(reason) => Ok(Err(reason)),
    }
}

/// Everything except for the unique indexes.
fn apply_steps<T: Tx>(
    rows: &mut Rows<'_, T>,
    change: &Change,
) -> Result<std::result::Result<Layer, Reason>> {
    let mut layer = Layer::new();
    let mut bytes = 0;
    for (step_no, step) in change.steps().iter().enumerate() {
        match apply_step(rows, &mut layer, step)? {
            Ok(more) => bytes += more,
            Err(problem) => {
                return Ok(Err(Reason::Step {
                    step: step_no,
                    problem,
                }));
            }
        }
        if step_no > 0 && bytes > rows.schema().row_limit() {
            return Ok(Err(Reason::RowsTooLarge { step: step_no }));
        }
    }
    Ok(Ok(layer))
}

/// The rows that are different now, sorted by table and key.
fn effect_of<T: Tx>(rows: &mut Rows<'_, T>, layer: Layer) -> Result<Vec<RowChange>> {
    let mut effect = Vec::new();
    for (table, changed) in layer {
        for (key, new) in changed {
            let old = rows.get(table, &key)?.cloned();
            if old != new {
                effect.push(RowChange {
                    table,
                    key,
                    old,
                    new,
                });
            }
        }
    }
    Ok(effect)
}

/// Returns the size of the row before and after the step.
fn apply_step<T: Tx>(
    rows: &mut Rows<'_, T>,
    layer: &mut Layer,
    step: &Step,
) -> Result<std::result::Result<usize, Problem>> {
    let table = (rows.schema().table(step.table)).expect("the change was made for this schema");
    // Before the database sees them, which could fail for a value of the wrong type.
    for (&no, value) in table.key.iter().zip(&step.key.0) {
        if let Err(problem) = check_value(table, no, value) {
            return Ok(Err(problem));
        }
    }
    let changed = layer.entry(step.table).or_default();
    let current = match changed.get(&step.key) {
        Some(row) => row.as_ref(),
        None => rows.get(step.table, &step.key)?,
    };
    Ok(match next_row(table, step, current) {
        Ok(next) => {
            let bytes = [current, next.as_ref()].map(|row| row.map_or(0, row_bytes));
            changed.insert(step.key.clone(), next);
            Ok(bytes.iter().sum())
        }
        Err(problem) => Err(problem),
    })
}

/// The row after a step.
fn next_row(
    table: &Table,
    step: &Step,
    current: Option<&Row>,
) -> std::result::Result<Option<Row>, Problem> {
    let mut row = match (step.op, current) {
        (Op::Insert, Some(_)) => return Err(Problem::RowExists),
        (Op::Insert, None) => {
            let mut row = vec![Value::Null; table.columns.len()];
            for (no, value) in table.key.iter().zip(&step.key.0) {
                row[usize::from(no.0)] = value.clone();
            }
            row
        }
        (Op::Update | Op::Delete, None) => return Err(Problem::RowMissing),
        (Op::Update | Op::Delete, Some(row)) => row.clone(),
    };
    for (no, expected) in &step.expect {
        if row[usize::from(no.0)] != *expected {
            return Err(Problem::NotExpected(*no));
        }
    }
    if step.op == Op::Delete {
        return Ok(None);
    }
    for (no, value) in &step.set {
        row[usize::from(no.0)] = value.clone();
    }
    if step.op == Op::Insert {
        // All columns, since those that are left out are `NULL`.
        for (no, value) in (0..).map(ColumnNo).zip(&row) {
            check_value(table, no, value)?;
        }
    } else {
        for (no, value) in &step.set {
            check_value(table, *no, value)?;
        }
    }
    for &(no, amount) in &step.add {
        let value = &mut row[usize::from(no.0)];
        *value = add(table, no, value, amount)?;
    }
    Ok(Some(row))
}

fn column(table: &Table, no: ColumnNo) -> &Column {
    (table.column(no)).expect("the change was made for this schema")
}

/// Whether a value fits into a column. `no` must be a column of the table.
pub fn check_value(table: &Table, no: ColumnNo, value: &Value) -> std::result::Result<(), Problem> {
    let column = column(table, no);
    let too_long = match (column.ty, value) {
        (_, Value::Null) if column.nullable => false,
        (_, Value::Null) => return Err(Problem::NullNotAllowed(no)),
        (ColumnType::Bool, Value::Bool(_))
        | (ColumnType::Int32, Value::Int32(_))
        | (ColumnType::Int64, Value::Int64(_))
        | (ColumnType::UInt64, Value::UInt64(_))
        | (ColumnType::Float32, Value::Float32(_))
        | (ColumnType::Float64, Value::Float64(_))
        | (ColumnType::Timestamp, Value::Timestamp(_)) => false,
        (ColumnType::Text { max_bytes }, Value::Text(text)) => text.len() > max_bytes as usize,
        (ColumnType::Bytes { max_bytes }, Value::Bytes(bytes)) => bytes.len() > max_bytes as usize,
        _ => return Err(Problem::WrongType(no)),
    };
    if too_long {
        return Err(Problem::TooLong(no));
    }
    Ok(())
}

/// Add to a value that is already right for its column.
fn add(
    table: &Table,
    no: ColumnNo,
    value: &Value,
    amount: i64,
) -> std::result::Result<Value, Problem> {
    let sum = match (column(table, no).ty, value) {
        (ColumnType::Int32 | ColumnType::Int64 | ColumnType::UInt64, Value::Null) => {
            return Err(Problem::AddToNull(no));
        }
        (_, Value::Int32(value)) => (i64::from(*value).checked_add(amount))
            .and_then(|sum| i32::try_from(sum).ok())
            .map(Value::Int32),
        (_, Value::Int64(value)) => value.checked_add(amount).map(Value::Int64),
        (_, Value::UInt64(value)) => value.checked_add_signed(amount).map(Value::UInt64),
        _ => return Err(Problem::WrongType(no)),
    };
    sum.ok_or(Problem::AddOverflow(no))
}

/// The first unique index in which a changed row has the values of another row.
fn find_taken<T: Tx>(rows: &Rows<'_, T>, layer: &Layer) -> Result<Option<IndexNo>> {
    for (no, index) in rows.schema().unique() {
        let Some(changed) = layer.get(&index.table) else {
            continue;
        };
        let mut wanted = BTreeMap::new();
        for (key, row) in changed {
            if let Some(values) = row.as_ref().and_then(|row| index.values_of(row))
                && wanted.insert(values, key).is_some()
            {
                return Ok(Some(no));
            }
        }
        for values in wanted.keys() {
            // `rows` does not know this change yet. If the owner is one of the changed rows, it is
            // either the one that wants the values, or it has given them up.
            if let Some(owner) = rows.unique_owner(no, values)?
                && !changed.contains_key(&owner)
            {
                return Ok(Some(no));
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::contact::Contact;
    use crate::crypto::{ConnectionKey, DeviceKey, EpochKey, PersonKey, SpaceTag};
    use crate::errors::Error;
    use crate::governance::{DeviceRecord, Role};
    use crate::message::RemovedNotice;
    use crate::schema::Schema;
    use crate::test_tables::{
        LARGE, NOTE, SMALL, TASKS, TITLE, VOTES, delete, insert, schema, task, task_key, text,
        update,
    };
    use crate::tx::{EpochRecord, Hash, InviteRecord, Limit, LogEntry, Meta, OutboxEntry, Records};
    use crate::tx_mem::MemTx;

    /// Two tasks, `1: a` and `2: b`.
    fn two_tasks(schema: &Schema) -> MemTx<'_> {
        let mut tx = MemTx::new(schema);
        let tasks = [(1, "a"), (2, "b")].map(|(id, title)| RowChange {
            table: TASKS,
            key: task_key(id),
            old: None,
            new: Some(task(id, title, 0)),
        });
        tx.write(&tasks, &Records::default()).unwrap();
        tx
    }

    fn outcome(steps: Vec<Step>) -> Outcome {
        let schema = schema();
        let tx = two_tasks(&schema);
        let mut rows = Rows::new(&schema, &tx);
        let outcome = apply_change(&mut rows, &Change::new(&schema, steps).unwrap()).unwrap();
        match &outcome {
            Outcome::Applied(effect) => assert_eq!(&rows.difference(), effect),
            Outcome::DoesNotApply(_) => assert_eq!(rows.difference(), []),
        }
        outcome
    }

    fn applies(steps: Vec<Step>) -> bool {
        matches!(outcome(steps), Outcome::Applied(_))
    }

    /// The problem of the last step.
    fn problem(steps: Vec<Step>) -> Problem {
        let last = steps.len() - 1;
        match outcome(steps) {
            Outcome::DoesNotApply(Reason::Step { step, problem }) if step == last => problem,
            other => panic!("{other:?}"),
        }
    }

    const TAKEN: Outcome = Outcome::DoesNotApply(Reason::UniqueTaken(IndexNo(0)));

    #[test]
    fn a_row_must_exist_or_not() {
        assert_eq!(problem(vec![insert(1, "c")]), Problem::RowExists);
        assert_eq!(problem(vec![update(3, &[])]), Problem::RowMissing);
        assert_eq!(problem(vec![delete(3)]), Problem::RowMissing);
        assert_eq!(
            problem(vec![delete(1), update(1, &[])]),
            Problem::RowMissing
        );
        assert_eq!(
            problem(vec![insert(3, "c"), insert(3, "d")]),
            Problem::RowExists
        );
        assert!(applies(vec![insert(3, "c"), update(3, &[]), delete(3)]));
    }

    #[test]
    fn the_rows_of_a_change_have_a_limit_but_not_a_single_row() {
        // Two rows of 7 values with one letter each, before and after.
        let two_votes = 4 * (7 * 8 + 1);
        let schema = |limit| schema().with_row_limit(limit);
        let vote = |id| Step {
            add: vec![(VOTES, 1)],
            ..update(id, &[])
        };
        let outcome = |schema: &Schema, steps| {
            let tx = two_tasks(schema);
            let mut rows = Rows::new(schema, &tx);
            let change = Change::new(schema, steps).unwrap();
            let outcome = apply_change(&mut rows, &change).unwrap();
            assert!(matches!(outcome, Outcome::Applied(_)) || rows.difference().is_empty());
            outcome
        };
        let applied = |outcome| matches!(outcome, Outcome::Applied(_));
        let refused = |step| Outcome::DoesNotApply(Reason::RowsTooLarge { step });
        let both = vec![vote(1), vote(2)];
        assert!(applied(outcome(&schema(two_votes), both.clone())));
        assert_eq!(outcome(&schema(two_votes - 1), both), refused(1));
        assert!(applied(outcome(&schema(0), vec![vote(1)])));
        assert!(applied(outcome(&schema(0), vec![delete(1)])));
        // The same row counts again with each step.
        let again = vec![vote(1), vote(1), vote(1)];
        assert_eq!(outcome(&schema(two_votes), again), refused(2));
        let missing = vec![vote(1), vote(3)];
        let problem = Problem::RowMissing;
        let reason = Reason::Step { step: 1, problem };
        assert_eq!(outcome(&schema(0), missing), Outcome::DoesNotApply(reason));
    }

    #[test]
    fn the_effect_has_old_and_new_rows() {
        let steps = vec![delete(2), insert(2, "c"), insert(3, "b"), delete(1)];
        let row = |id, old: Option<&str>, new: Option<&str>| RowChange {
            table: TASKS,
            key: task_key(id),
            old: old.map(|title| task(id, title, 0)),
            new: new.map(|title| task(id, title, 0)),
        };
        assert_eq!(
            outcome(steps),
            Outcome::Applied(vec![
                row(1, Some("a"), None),
                row(2, Some("b"), Some("c")),
                row(3, None, Some("b")),
            ])
        );
        let nothing = vec![delete(1), insert(1, "a"), update(2, &[(TITLE, text("b"))])];
        assert_eq!(outcome(nothing), Outcome::Applied(vec![]));
    }

    #[test]
    fn earlier_steps_do_not_remain_if_a_later_one_fails() {
        let steps = vec![insert(3, "c"), delete(1), update(4, &[])];
        assert_eq!(problem(steps), Problem::RowMissing);
    }

    #[test]
    fn expected_values_must_match_exactly() {
        let expecting = |column, value| {
            let mut step = update(1, &[(VOTES, Value::Int64(5))]);
            step.expect = vec![(column, value)];
            vec![step]
        };
        assert!(applies(expecting(TITLE, text("a"))));
        assert!(applies(expecting(NOTE, Value::Null)));
        assert!(applies(expecting(VOTES, Value::Int64(0))), "the old value");
        for (column, value) in [
            (TITLE, text("b")),
            (TITLE, Value::Null),
            (NOTE, text("")),
            (VOTES, Value::UInt64(0)),
        ] {
            let problem = problem(expecting(column, value));
            assert_eq!(problem, Problem::NotExpected(column));
        }
        let mut step = delete(1);
        step.expect = vec![(TITLE, text("b"))];
        assert_eq!(problem(vec![step]), Problem::NotExpected(TITLE));
    }

    #[test]
    fn adding_checks_the_range_of_the_column() {
        let adding = |column, start, amount| {
            let mut step = update(1, &[]);
            step.add = vec![(column, amount)];
            vec![update(1, &[(column, start)]), step]
        };
        for (column, start, amount) in [
            (SMALL, Value::Int32(i32::MAX - 1), 1),
            (VOTES, Value::Int64(i64::MAX), i64::MIN),
            (LARGE, Value::UInt64(1), -1),
            (LARGE, Value::UInt64(u64::MAX), 0),
        ] {
            assert!(applies(adding(column, start, amount)));
        }
        for (column, start, amount) in [
            (SMALL, Value::Int32(i32::MAX), 1),
            (SMALL, Value::Int32(-1), i64::MIN),
            (VOTES, Value::Int64(i64::MAX), 1),
            (LARGE, Value::UInt64(0), -1),
            (LARGE, Value::UInt64(u64::MAX), 1),
        ] {
            let problem = problem(adding(column, start, amount));
            assert_eq!(problem, Problem::AddOverflow(column));
        }
        let null = adding(SMALL, Value::Null, 0);
        assert_eq!(problem(null), Problem::AddToNull(SMALL));
        for title in [text("a"), Value::Null] {
            assert_eq!(problem(adding(TITLE, title, 1)), Problem::WrongType(TITLE));
        }
    }

    #[test]
    fn values_must_fit_their_column() {
        let set = |column, value| vec![update(1, &[(column, value)])];
        assert!(applies(set(TITLE, text("ää"))));
        assert_eq!(problem(set(TITLE, text("äää"))), Problem::TooLong(TITLE));
        assert!(applies(set(TITLE, Value::Null)));
        let null = set(VOTES, Value::Null);
        assert_eq!(problem(null), Problem::NullNotAllowed(VOTES));
        let small = set(VOTES, Value::Int32(1));
        assert_eq!(problem(small), Problem::WrongType(VOTES));

        let mut step = insert(3, "c");
        step.set.pop();
        assert_eq!(problem(vec![step]), Problem::NullNotAllowed(VOTES));

        let id = ColumnNo(1);
        for op in [insert(1, "c"), update(1, &[]), delete(1)] {
            let mut step = op.clone();
            step.key.0[1] = Value::Int64(1);
            assert_eq!(problem(vec![step]), Problem::WrongType(id));
            let mut step = op;
            step.key.0[1] = Value::Null;
            assert_eq!(problem(vec![step]), Problem::NullNotAllowed(id));
        }
    }

    #[test]
    fn unique_values_are_checked_after_the_last_step() {
        let title = |id, title: &str| update(id, &[(TITLE, text(title))]);
        assert_eq!(outcome(vec![title(1, "b")]), TAKEN);
        assert_eq!(outcome(vec![insert(3, "a")]), TAKEN);
        assert_eq!(outcome(vec![insert(3, "c"), insert(4, "c")]), TAKEN);
        assert!(applies(vec![title(1, "b"), title(2, "a")]), "a swap");
        assert!(applies(vec![insert(3, "a"), delete(1)]));
        assert!(applies(vec![title(1, "b"), title(1, "a")]));
        assert_eq!(outcome(vec![title(1, "b"), title(2, "b")]), TAKEN);
    }

    #[test]
    fn unique_values_do_not_count_across_spaces_or_for_null() {
        let mut elsewhere = insert(3, "a");
        elsewhere.key.0[0] = Value::UInt64(8);
        assert!(applies(vec![elsewhere]));
        let null = |id| update(id, &[(TITLE, Value::Null)]);
        assert!(applies(vec![null(1), null(2)]));
    }

    #[test]
    fn later_changes_see_earlier_ones() {
        let schema = schema();
        let tx = two_tasks(&schema);
        let mut rows = Rows::new(&schema, &tx);
        let mut apply = |steps| {
            let change = Change::new(&schema, steps).unwrap();
            apply_change(&mut rows, &change).unwrap()
        };
        assert!(matches!(
            apply(vec![update(1, &[(TITLE, text("c"))])]),
            Outcome::Applied(_)
        ));
        assert_eq!(apply(vec![insert(3, "c")]), TAKEN);
        assert!(matches!(apply(vec![insert(3, "a")]), Outcome::Applied(_)));
        assert_eq!(apply(vec![update(1, &[(TITLE, text("a"))])]), TAKEN);
    }

    /// Fails at one call and works at all others.
    struct Failing<'a> {
        tx: MemTx<'a>,
        calls_left: Cell<usize>,
    }

    impl Failing<'_> {
        fn call(&self) -> Result<()> {
            let left = self.calls_left.get();
            self.calls_left.set(left.wrapping_sub(1));
            if left == 0 {
                return Err(Error::Device("disk full".into()));
            }
            Ok(())
        }
    }

    impl Tx for Failing<'_> {
        fn get(&self, table: TableNo, key: &Key) -> Result<Option<Row>> {
            self.call()?;
            self.tx.get(table, key)
        }

        fn unique_owner(&self, index: IndexNo, values: &[Value]) -> Result<Option<Key>> {
            self.call()?;
            self.tx.unique_owner(index, values)
        }

        // Applying a change needs nothing else.
        fn meta(&self) -> Result<Option<Meta>> {
            unreachable!()
        }

        fn outbox(&self) -> Result<Vec<OutboxEntry>> {
            unreachable!()
        }

        fn log(&self, _: u64, _: Limit) -> Result<Vec<LogEntry>> {
            unreachable!()
        }

        fn seen(&self) -> Result<BTreeMap<DeviceKey, u64>> {
            unreachable!()
        }

        fn members(&self) -> Result<BTreeMap<PersonKey, Role>> {
            unreachable!()
        }

        fn devices(&self) -> Result<BTreeMap<DeviceKey, DeviceRecord>> {
            unreachable!()
        }

        fn epochs(&self) -> Result<BTreeMap<u64, EpochRecord>> {
            unreachable!()
        }

        fn invites(&self) -> Result<BTreeMap<Hash, InviteRecord>> {
            unreachable!()
        }

        fn new_keys(&self) -> Result<BTreeMap<SpaceTag, EpochKey>> {
            unreachable!()
        }

        fn removals(&self) -> Result<BTreeMap<DeviceKey, RemovedNotice>> {
            unreachable!()
        }

        fn removed_keys(&self) -> Result<BTreeMap<DeviceKey, ConnectionKey>> {
            unreachable!()
        }

        fn contacts(&self) -> Result<BTreeMap<DeviceKey, Contact>> {
            unreachable!()
        }

        fn cards(&self) -> Result<BTreeMap<PersonKey, crate::names::PersonCard>> {
            unreachable!()
        }

        fn carried(&self) -> Result<BTreeMap<(DeviceKey, u64), crate::tx::Carried>> {
            unreachable!()
        }

        fn carried_envelope(
            &self,
            _: DeviceKey,
            _: u64,
        ) -> Result<Option<crate::envelope::Envelope>> {
            unreachable!()
        }

        fn mail(&self) -> Result<Option<crate::tx::MailRecord>> {
            unreachable!()
        }

        fn write(&mut self, _: &[RowChange], _: &Records) -> Result<()> {
            unreachable!()
        }
    }

    #[test]
    fn a_failure_of_the_device_is_not_a_result() {
        let schema = schema();
        let steps = vec![insert(3, "c"), delete(1), update(2, &[(TITLE, text("a"))])];
        let change = Change::new(&schema, steps).unwrap();
        // Three rows and two titles are looked up.
        for calls in 0..=5 {
            let tx = Failing {
                tx: two_tasks(&schema),
                calls_left: Cell::new(calls),
            };
            let mut rows = Rows::new(&schema, &tx);
            let outcome = apply_change(&mut rows, &change);
            if calls == 5 {
                assert!(matches!(outcome, Ok(Outcome::Applied(_))));
                continue;
            }
            assert_eq!(outcome, Err(Error::Device("disk full".into())));
            assert_eq!(rows.difference(), []);
            // The same change succeeds afterwards.
            let again = apply_change(&mut rows, &change).unwrap();
            assert!(matches!(again, Outcome::Applied(effect) if effect.len() == 3));
        }
    }

    #[test]
    fn a_refusal_stays_the_same_as_bytes() {
        let no = ColumnNo(7);
        let problems = [
            Problem::RowMissing,
            Problem::RowExists,
            Problem::NotExpected(no),
            Problem::WrongType(no),
            Problem::TooLong(no),
            Problem::NullNotAllowed(no),
            Problem::AddToNull(no),
            Problem::AddOverflow(no),
        ];
        let steps = problems.map(|problem| Reason::Step {
            step: 70_000,
            problem,
        });
        let others = [
            Reason::RowsTooLarge { step: 3 },
            Reason::UniqueTaken(IndexNo(300)),
            Reason::OtherSpace { step: 1 },
            Reason::NotAllowed,
        ];
        for reason in steps.into_iter().chain(others) {
            for table in [None, Some(TableNo(0)), Some(TableNo(9))] {
                let refusal = Refusal { reason, table };
                let bytes = refusal.encode();
                assert_eq!(Refusal::decode(&bytes), Some(refusal));
                assert_eq!(Refusal::decode(&bytes[1..]), None);
                // Every other value says something else, or nothing.
                for at in 0..bytes.len() {
                    let mut changed = bytes;
                    changed[at] ^= 0x15;
                    assert_ne!(Refusal::decode(&changed), Some(refusal));
                }
            }
        }
    }
}
