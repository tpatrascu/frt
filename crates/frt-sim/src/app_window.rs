//! Random scrolling through a long list, of which the app has only a range. Belongs to
//! `--test app-table`.
//!
//! The list has groups of rows with gaps of any size between them, and changes meanwhile. When the
//! table asks for nothing more, it must have the rows of its range, and enough of them on both sides
//! of the visible ones.

use std::collections::BTreeMap;

use arrow_array::cast::AsArray;
use arrow_array::types::Int64Type;
use arrow_array::{Int64Array, RecordBatch};
use fdb_query::exec::batch::ExecBatch;
use fdb_query::local::LocalTable;
use fdb_query::types::{ColumnDef, DataType, Value};
use frt_app::{Bundle, Column, Row, Version, WindowRange, WindowRow, WindowedLiveTable};

use crate::app_table::Counts;
use crate::rng::Rng;

enum Event {}

impl Row for Event {
    type Key = i64;
    type OrderKey = i64;
    type Borrowed<'a> = (i64, i64);

    const COLUMNS: &'static [Column] = &[
        Column {
            name: "id",
            data_type: DataType::Int64,
            nullable: false,
        },
        Column {
            name: "at",
            data_type: DataType::Timestamp,
            nullable: false,
        },
    ];

    fn borrow(batch: &RecordBatch, row: usize) -> (i64, i64) {
        (Self::key_at(batch, row), Self::order_key_at(batch, row))
    }

    fn key_at(batch: &RecordBatch, row: usize) -> i64 {
        batch.column(0).as_primitive::<Int64Type>().value(row)
    }

    fn order_key_at(batch: &RecordBatch, row: usize) -> i64 {
        let times = batch.column(1);
        let times = times.as_primitive::<arrow_array::types::TimestampMicrosecondType>();
        times.value(row)
    }
}

impl WindowRow for Event {
    type Window = i64;

    fn window_of(order: &i64) -> i64 {
        *order
    }
}

type Range = WindowRange<i64>;

struct List {
    rng: Rng,
    /// All rows, from the key to the time.
    all: BTreeMap<i64, i64>,
    /// Those in the app.
    loaded: BTreeMap<i64, i64>,
    window: WindowedLiveTable<Event>,
    margin: usize,
    visible: usize,
    version: u64,
    /// Whether the app knows the number of all rows.
    counted: bool,
}

pub fn run(seed: u64, counts: &mut Counts) -> Result<(), String> {
    let mut rng = Rng::new(seed);
    let mut all = BTreeMap::new();
    let mut time = rng.next() as i64 / 4;
    for _ in 0..rng.below(5) {
        // The distance between rows is different in each group, and can be 0.
        let distance = *rng.pick(&[1, 2, 1_000, 1 << 40]);
        for _ in 0..rng.below(300) {
            time = time.saturating_add(rng.below(distance) as i64);
            all.insert(all.len() as i64, time);
        }
        time = time.saturating_add((rng.next() >> (4 + rng.below(60))) as i64);
    }
    let start = all.get(&(all.len() as i64 / 2)).copied().unwrap_or(0);
    let range = Range {
        low: start.saturating_sub(rng.below(1_000) as i64),
        high: start.saturating_add(rng.below(1_000) as i64),
    };
    let margin = 1 + rng.below(60);
    let mut list = List {
        all,
        loaded: BTreeMap::new(),
        window: WindowedLiveTable::new(range, margin),
        margin,
        visible: 1 + rng.below(30),
        version: 1,
        counted: rng.percent(50),
        rng,
    };
    list.load(range, true)?;
    for _ in 0..4 {
        counts.steps += 1;
        if list.rng.percent(40) {
            list.change();
            list.load(list.window.range(), false)?;
        }
        if list.rng.percent(30) && !list.all.is_empty() {
            counts.window_jumps += 1;
            let at = list.rng.below(list.all.len());
            let time = *list.all.values().nth(at).expect("below the number of rows");
            let range = list.window.jump_to(time);
            if !range.contains(time) {
                return Err(format!("the jump to {time} asks for {range:?}"));
            }
            list.load(range, false)?;
        }
        list.scroll(counts)?;
    }
    Ok(())
}

impl List {
    /// Rows are added, move and disappear anywhere.
    fn change(&mut self) {
        for _ in 0..self.rng.below(20) {
            let key = self.rng.below(1_500) as i64;
            if self.rng.percent(40) {
                self.all.remove(&key);
                continue;
            }
            let near = match self.all.is_empty() {
                true => 0,
                false => {
                    let at = self.rng.below(self.all.len());
                    *self.all.values().nth(at).expect("below the number of rows")
                }
            };
            self.all
                .insert(key, near.saturating_add(self.rng.below(5) as i64));
        }
    }

    /// Send the rows of a range, as a snapshot or as the difference to the last ones.
    fn load(&mut self, range: Range, first: bool) -> Result<(), String> {
        let next: BTreeMap<_, _> = (self.all.iter())
            .filter(|(_, time)| range.contains(**time))
            .map(|(key, time)| (*key, *time))
            .collect();
        self.version += 1;
        let version = Version(self.version);
        let bundle = if first || self.rng.percent(20) {
            let rows: Vec<_> = next.iter().map(|(key, time)| (*key, *time, 1)).collect();
            Some(Bundle::snapshot(version, batch(&rows)))
        } else {
            let removed = self
                .loaded
                .iter()
                .filter(|(key, time)| next.get(key) != Some(time));
            let added = next
                .iter()
                .filter(|(key, time)| self.loaded.get(key) != Some(time));
            let removed = removed.map(|(key, time)| (*key, *time, -1));
            let rows: Vec<_> = removed
                .chain(added.map(|(key, time)| (*key, *time, 1)))
                .collect();
            // Without a difference, the store sends nothing.
            (!rows.is_empty()).then(|| Bundle::delta(version, batch(&rows)))
        };
        if let Some(bundle) = bundle {
            let applied = self.window.apply_bundle(bundle);
            applied.map_err(|error| format!("window: {error}"))?;
        }
        if self.counted {
            self.window.set_total(self.all.len());
        }
        self.loaded = next;
        self.window.range_loaded();
        match self.window.range() == range {
            true => Ok(()),
            false => Err(format!("the range is {:?}", self.window.range())),
        }
    }

    /// Scroll to a random row and load until nothing is missing.
    fn scroll(&mut self, counts: &mut Counts) -> Result<(), String> {
        let len = self.window.table().len();
        let mut first = (len > 0).then(|| {
            let at = self.rng.below(len);
            *self
                .window
                .table()
                .key_at(at)
                .expect("below the number of rows")
        });
        let mut before = usize::MAX;
        for _ in 0..300 {
            let table = self.window.table();
            table.check()?;
            let rows = table.rows(0..usize::MAX).map(|(_, row)| row);
            let mut expected: Vec<_> = self
                .loaded
                .iter()
                .map(|(key, time)| (*key, *time))
                .collect();
            expected.sort_by_key(|(key, time)| (*time, *key));
            if !rows.eq(expected.iter().copied()) {
                return Err("the rows of the range are different".into());
            }
            first = first.or_else(|| table.key_at(0).copied());
            let start = first.map_or(Some(0), |key| table.position_of(&key));
            let start = start.ok_or("a visible row has disappeared")?;
            let visible = start..start + self.visible;
            let Some(range) = self.window.scroll_to(visible.clone()) else {
                return self.enough(visible);
            };
            counts.window_moves += 1;
            counts.window_gaps += u64::from(self.window.table().len() == before);
            before = self.window.table().len();
            self.load(range, false)?;
        }
        Err("it always asks for more".into())
    }

    fn enough(&self, visible: std::ops::Range<usize>) -> Result<(), String> {
        let len = self.window.table().len();
        let range = self.window.range();
        let end = visible.end.min(len);
        let more_above = self.all.values().any(|time| *time < range.low);
        let more_below = self.all.values().any(|time| *time > range.high);
        let half = self.margin.div_ceil(2);
        if (more_above && visible.start < half) || (more_below && len - end < half) {
            return Err(format!(
                "{visible:?} of {len} rows are visible, and it wants no others"
            ));
        }
        Ok(())
    }
}

fn batch(rows: &[(i64, i64, i64)]) -> ExecBatch {
    let columns = Event::COLUMNS.iter();
    let columns =
        columns.map(|column| ColumnDef::new(column.name, column.data_type, column.nullable));
    let table = LocalTable::new("events", columns.collect());
    let values = rows
        .iter()
        .map(|(key, time, _)| vec![Value::Int64(*key), Value::Timestamp(*time)]);
    let batch = table.batch(values).expect("valid rows");
    let weights = Int64Array::from_iter_values(rows.iter().map(|row| row.2));
    ExecBatch::with_weights(batch, weights).expect("a weight for each row")
}
