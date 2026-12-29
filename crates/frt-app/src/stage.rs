//! A staging area: changes that are saved together, or not at all.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use fdb_query::types::{OrdValue, Value};

use crate::backend::{
    Backend, ChangeBatch, Previewed, PreviewedRow, RowStep, SqlStep, Statement, Step, StoreError,
    Submitted,
};
use crate::bundle::Version;
use crate::command::{CommandError, DoneWhen, Result};
use crate::overlay::{RowId, StageOverlay, StagedRow, added, change};
use crate::staging::{NewRow, NewValues, SavedRow, Staging, TableInfo, TableKey};

/// The pauses of a command while the store is busy. Afterwards, it gives up.
pub const BUSY_PAUSES: [Duration; 3] = [
    Duration::from_millis(20),
    Duration::from_millis(50),
    Duration::from_millis(100),
];

/// Collects the changes of a [`command`](crate::command), or of a form that stays open for a while.
///
/// `schema!` adds a function for each table, such as `tx.tasks()`. Nothing is saved before
/// [`commit`](Stage::commit).
///
/// **What was read becomes a condition.** [`get`](Staging::get) returns a row that notes which of its
/// columns are read. If the area changes the row too, the store saves everything only if these
/// columns still have the same values. For a row that is only read, call
/// [`expect_unchanged`](Stage::expect_unchanged).
///
/// `tx.sql("...")` works in a function with `#[command]`, which checks the statement while the app is
/// compiled. Only the store knows what it does, so `get` returns rows without its effect.
pub struct Stage {
    backend: Arc<dyn Backend>,
    /// The pauses while the store is busy. A form has none, because its thread draws the screen.
    pauses: &'static [Duration],
    command: &'static str,
    done_when: DoneWhen,
    steps: Vec<Staged>,
    /// Where the last change of a row is. Only since the last statement, because that could have
    /// changed the row too.
    last: HashMap<RowRef, usize>,
    read: BTreeMap<RowRef, ReadRow>,
}

/// The name of a table and the key of a row.
type RowRef = (&'static str, RowId);

enum Staged {
    Row {
        table: &'static TableInfo,
        key: Vec<Value>,
        change: StagedRow,
    },
    Sql(SqlStep),
    /// The change was taken back.
    Nothing,
}

/// A row that the area has asked for.
struct ReadRow {
    table: &'static TableInfo,
    /// As it was then. All later calls get this one, so that the conditions fit together.
    saved: Vec<Value>,
    noted: Arc<[AtomicBool]>,
    is_checked: bool,
}

/// A row for a command. It notes which of its saved values are read.
#[derive(Debug, Clone)]
pub struct TrackedRow {
    values: Vec<Value>,
    /// Columns that do not have a saved value, because the area has set them before, or that are in
    /// the key.
    own: Vec<bool>,
    noted: Arc<[AtomicBool]>,
}

impl SavedRow for TrackedRow {
    fn read(&self, column: usize) -> &Value {
        if !self.own[column] {
            self.noted[column].store(true, Ordering::Relaxed);
        }
        &self.values[column]
    }
}

fn row_ref(table: &TableInfo, key: &[Value]) -> RowRef {
    (table.name, key.iter().cloned().map(OrdValue).collect())
}

impl Stage {
    pub fn new(backend: Arc<dyn Backend>) -> Self {
        Self {
            pauses: &[],
            ..Self::for_command(backend, "", DoneWhen::Saved)
        }
    }

    pub(crate) fn for_command(
        backend: Arc<dyn Backend>,
        command: &'static str,
        done_when: DoneWhen,
    ) -> Self {
        Self {
            backend,
            pauses: &BUSY_PAUSES,
            command,
            done_when,
            steps: Vec::new(),
            last: HashMap::new(),
            read: BTreeMap::new(),
        }
    }

    /// Ask the store, and again if it is busy. Then it has not done anything yet.
    fn ask<T>(
        &self,
        call: impl Fn(&dyn Backend) -> std::result::Result<T, StoreError>,
    ) -> std::result::Result<T, StoreError> {
        for pause in self.pauses {
            match call(&*self.backend) {
                Err(StoreError::Busy) => thread::sleep(*pause),
                result => return result,
            }
        }
        call(&*self.backend)
    }

    /// Whether there is nothing to save.
    pub fn is_empty(&self) -> bool {
        self.steps
            .iter()
            .all(|step| matches!(step, Staged::Nothing))
    }

    /// Save only if the row still has the values that were read, although the area does not change
    /// it. If nothing was read, the row only has to exist.
    ///
    /// The app needs the right to update the table.
    pub fn expect_unchanged<K: TableKey>(&mut self, id: &K) -> Result {
        K::mark_row();
        K::mark_check();
        let key = id.values();
        self.saved(&K::TABLE, &key)?.is_checked = true;
        Ok(())
    }

    /// The changes by key, for views over live queries. The effect of a statement is not in it.
    pub fn overlay(&self) -> StageOverlay {
        let mut overlay = StageOverlay::default();
        for step in &self.steps {
            if let Staged::Row { table, key, change } = step {
                overlay.change(table, key, change.clone());
            }
        }
        overlay
    }

    /// Everything that [`commit`](Stage::commit) would send.
    pub fn batch(&self) -> ChangeBatch {
        let mut steps = Vec::with_capacity(self.steps.len());
        // The first change of a row carries its conditions, if no statement comes before. Otherwise
        // the statement could have changed the row.
        let mut expected: BTreeMap<_, _> = (self.read.iter())
            .map(|(row, read)| (row.clone(), read.expect()))
            .collect();
        let mut has_sql = false;
        let mut early = Vec::new();
        let mut check = |row: &RowRef, expect| {
            let ReadRow { table, .. } = &self.read[row];
            early.push(Step::Row(RowStep {
                table,
                key: row.1.iter().map(|value| value.0.clone()).collect(),
                change: StagedRow::Updated {
                    set: Vec::new(),
                    add: Vec::new(),
                },
                expect,
            }));
        };
        for step in &self.steps {
            match step {
                Staged::Sql(step) => {
                    has_sql = true;
                    steps.push(Step::Sql(step.clone()));
                }
                Staged::Row { table, key, change } => {
                    let row = row_ref(table, key);
                    // A new row has no values that could be expected.
                    let can_carry = !has_sql && !matches!(change, StagedRow::Inserted(_));
                    let mut expect = expected.remove(&row).unwrap_or_default();
                    if !can_carry && !expect.is_empty() {
                        check(&row, std::mem::take(&mut expect));
                    }
                    steps.push(Step::Row(RowStep {
                        table,
                        key: key.clone(),
                        change: change.clone(),
                        expect,
                    }));
                }
                Staged::Nothing => {}
            }
        }
        for (row, expect) in expected {
            if self.read[&row].is_checked {
                check(&row, expect);
            }
        }
        early.append(&mut steps);
        ChangeBatch {
            command: self.command,
            done_when: self.done_when,
            steps: early,
        }
    }

    /// Save everything as one transaction. `None` if there was nothing to save.
    ///
    /// Afterwards the area is empty. If it fails, the area keeps everything.
    pub fn commit(&mut self) -> Result<Option<Version>> {
        let batch = self.batch();
        if batch.steps.is_empty() {
            return Ok(None);
        }
        match self.ask(|backend| backend.submit(&batch))? {
            Submitted::Saved(version) => {
                self.clear();
                Ok(Some(version))
            }
            Submitted::Conflict(conflict) => Err(CommandError::Conflict(conflict)),
            Submitted::Rejected(rejected) => Err(CommandError::Rejected(rejected)),
        }
    }

    /// All rows that would be different after a [`commit`](Stage::commit). Nothing is saved.
    pub fn preview(&self) -> Result<Vec<PreviewedRow>> {
        let batch = self.batch();
        if batch.steps.is_empty() {
            return Ok(Vec::new());
        }
        match self.ask(|backend| backend.preview(&batch))? {
            Previewed::Changes(rows) => Ok(rows),
            Previewed::Conflict(conflict) => Err(CommandError::Conflict(conflict)),
            Previewed::Rejected(rejected) => Err(CommandError::Rejected(rejected)),
        }
    }

    /// Forget all changes, and what was read.
    pub fn clear(&mut self) {
        self.steps.clear();
        self.last.clear();
        self.read.clear();
    }

    /// `#[command]` writes this for `tx.sql("...")`.
    #[doc(hidden)]
    pub fn run_statement(&mut self, statement: &'static Statement, values: Vec<Value>) -> Result {
        self.steps.push(Staged::Sql(SqlStep { statement, values }));
        self.last.clear();
        Ok(())
    }

    /// The saved row, from the store or from an earlier call.
    fn saved(&mut self, table: &'static TableInfo, key: &[Value]) -> Result<&mut ReadRow> {
        let row = row_ref(table, key);
        if !self.read.contains_key(&row) {
            let saved = self.ask(|backend| backend.get(table, key))?;
            let saved = saved.ok_or(CommandError::Missing { table: table.name })?;
            let noted = table.columns.iter().map(|_| AtomicBool::new(false));
            self.read.insert(
                row.clone(),
                ReadRow {
                    table,
                    saved,
                    noted: noted.collect(),
                    is_checked: false,
                },
            );
        }
        Ok(self.read.get_mut(&row).expect("it was just inserted"))
    }

    /// Changes of a row, in their order.
    fn changes(&self, table: &TableInfo, key: &[Value]) -> impl Iterator<Item = &StagedRow> {
        let wanted = row_ref(table, key);
        self.steps.iter().filter_map(move |step| match step {
            Staged::Row { table, key, change } if row_ref(table, key) == wanted => Some(change),
            _ => None,
        })
    }

    /// A row that this area has inserted can only change in columns that it was given.
    fn check_new(&self, table: &'static TableInfo, key: &[Value], column: usize) -> Result {
        let row = row_ref(table, key);
        let changes = self.steps.iter().rev().filter_map(|step| match step {
            Staged::Row { table, key, change } => (row_ref(table, key) == row).then_some(change),
            _ => None,
        });
        // Whatever came before a new row does not matter.
        let mut changes = changes.skip_while(|change| matches!(change, StagedRow::Updated { .. }));
        match changes.next() {
            Some(StagedRow::Inserted(new)) if !new.is_given(column) => {
                Err(CommandError::NotGiven {
                    table: table.name,
                    column: table.columns[column].name,
                })
            }
            _ => Ok(()),
        }
    }

    /// Add a change of a row. It becomes one step with the last change of the same row, so that an
    /// area that is open for long does not grow with every input. The store checks everything at the
    /// end of a batch, so the order between rows makes no difference.
    fn put(&mut self, table: &'static TableInfo, key: Vec<Value>, next: StagedRow) -> Result {
        let row = row_ref(table, &key);
        let Some(&at) = self.last.get(&row) else {
            self.last.insert(row, self.steps.len());
            self.steps.push(Staged::Row {
                table,
                key,
                change: next,
            });
            return Ok(());
        };
        let Staged::Row { change, .. } = &mut self.steps[at] else {
            unreachable!("only changes of rows are in the list");
        };
        match (&*change, &next) {
            (StagedRow::Deleted, StagedRow::Inserted(_)) => {
                self.last.insert(row, self.steps.len());
                self.steps.push(Staged::Row {
                    table,
                    key,
                    change: next,
                });
            }
            (StagedRow::Deleted, _) => return Err(CommandError::Missing { table: table.name }),
            (_, StagedRow::Inserted(_)) => {
                return Err(CommandError::Exists { table: table.name });
            }
            // The store would refuse to delete what the same batch has inserted.
            (StagedRow::Inserted(_), StagedRow::Deleted) => {
                self.steps[at] = Staged::Nothing;
                self.last.remove(&row);
                // If the row was deleted before, that stays.
                let before = self.steps.iter().rposition(|step| {
                    matches!(step, Staged::Row { table, key, .. } if row_ref(table, key) == row)
                });
                if let Some(before) = before
                    && !(self.steps[before..].iter()).any(|step| matches!(step, Staged::Sql(_)))
                {
                    self.last.insert(row, before);
                }
            }
            _ => change.then(next),
        }
        Ok(())
    }
}

impl Staging for Stage {
    type Row = TrackedRow;
    type Error = CommandError;

    fn get(&mut self, table: &'static TableInfo, key: Vec<Value>) -> Result<TrackedRow> {
        let missing = || CommandError::Missing { table: table.name };
        let changes: Vec<_> = self.changes(table, &key).cloned().collect();
        // What comes before the last new row does not matter.
        let new = changes
            .iter()
            .rposition(|change| !matches!(change, StagedRow::Updated { .. }));
        let (mut row, rest) = match new {
            Some(at) => {
                let StagedRow::Inserted(new) = &changes[at] else {
                    return Err(missing());
                };
                let row = TrackedRow {
                    values: new.values().to_vec(),
                    own: vec![true; new.values().len()],
                    noted: Arc::new([]),
                };
                (row, &changes[at + 1..])
            }
            None => {
                let read = self.saved(table, &key)?;
                let row = TrackedRow {
                    values: read.saved.clone(),
                    own: (0..table.columns.len())
                        .map(|column| table.key.contains(&column))
                        .collect(),
                    noted: Arc::clone(&read.noted),
                };
                (row, &changes[..])
            }
        };
        for next in rest {
            if let StagedRow::Updated { set, add } = next {
                change(set, add, Some, &mut row.values);
                // After adding, the value still depends on the saved one.
                set.iter().for_each(|(column, _)| row.own[*column] = true);
            }
        }
        Ok(row)
    }

    fn insert(&mut self, table: &'static TableInfo, row: NewRow) -> Result {
        let key = table.key.iter().map(|&column| row.values()[column].clone());
        self.put(table, key.collect(), StagedRow::Inserted(row))
    }

    fn update(&mut self, table: &'static TableInfo, key: Vec<Value>, set: NewValues) -> Result {
        let set = set.into_vec();
        if set.is_empty() {
            return Ok(());
        }
        for (column, _) in &set {
            self.check_new(table, &key, *column)?;
        }
        let add = Vec::new();
        self.put(table, key, StagedRow::Updated { set, add })
    }

    fn add(
        &mut self,
        table: &'static TableInfo,
        key: Vec<Value>,
        column: usize,
        amount: i64,
    ) -> Result {
        self.check_new(table, &key, column)?;
        // The store checks this too, but only for what does not become one step here.
        let last = self.last.get(&row_ref(table, &key));
        let can_add = match last.map(|&at| &self.steps[at]) {
            Some(Staged::Row { change, .. }) => match change {
                StagedRow::Inserted(row) => added(&row.values()[column], amount).is_some(),
                StagedRow::Updated { set, add } => {
                    let find = |(other, _): &&(usize, _)| *other == column;
                    match set.iter().find(|(other, _)| *other == column) {
                        Some((_, value)) => added(value, amount).is_some(),
                        None => {
                            let before = add.iter().find(find).map_or(0, |(_, amount)| *amount);
                            before.checked_add(amount).is_some()
                        }
                    }
                }
                StagedRow::Deleted => true,
            },
            _ => true,
        };
        if !can_add {
            return Err(CommandError::CannotAdd {
                table: table.name,
                column: table.columns[column].name,
            });
        }
        let (set, add) = (Vec::new(), vec![(column, amount)]);
        self.put(table, key, StagedRow::Updated { set, add })
    }

    fn delete(&mut self, table: &'static TableInfo, key: Vec<Value>) -> Result {
        self.put(table, key, StagedRow::Deleted)
    }
}

impl ReadRow {
    /// The columns that were read, with their saved values.
    fn expect(&self) -> Vec<(usize, Value)> {
        let noted = self.noted.iter().zip(&self.saved).enumerate();
        noted
            .filter(|(_, (noted, _))| noted.load(Ordering::Relaxed))
            .map(|(column, (_, value))| (column, value.clone()))
            .collect()
    }
}

impl fmt::Debug for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Stage")
            .field("command", &self.command)
            .field("steps", &self.batch().steps)
            .finish_non_exhaustive()
    }
}
