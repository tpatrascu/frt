//! Tests of [`LiveTable`], also with a second thread. Random ones are in `frt-sim`.

use std::sync::Arc;
use std::sync::mpsc::channel;

use arrow_array::cast::AsArray;
use arrow_array::{Array, Int64Array, RecordBatch};
use fdb_query::exec::batch::ExecBatch;

use crate::background::Worker;
use crate::bundle::{
    Batch, BatchId, Bundle, BundleError, Change, ChangeSummary, ChangedRow, Version,
};
use crate::chunk::MAX_SMALL_CHUNKS;
use crate::row::ColumnMask;
use crate::table::{ChunkInfo, LiveTable};
use crate::test_rows::{DONE, POS, TITLE, Task, TaskRow, batch, task, weighted};

type Table = LiveTable<Task>;

fn snapshot(rows: &[TaskRow<'_>]) -> Bundle {
    Bundle::snapshot(Version(1), batch(rows))
}

fn table(rows: &[TaskRow<'_>]) -> Table {
    let mut table = Table::new();
    table.apply_bundle(snapshot(rows)).unwrap();
    table
}

fn delta(rows: &[(TaskRow<'_>, i64)]) -> Bundle {
    Bundle::delta(Version(2), weighted(rows))
}

fn ids(table: &Table) -> Vec<i64> {
    table.check().unwrap();
    table.rows(0..usize::MAX).map(|(id, _)| *id).collect()
}

fn updated(key: i64, columns: &[usize]) -> ChangedRow<i64> {
    ChangedRow::Updated {
        key,
        columns: columns.iter().copied().collect(),
    }
}

/// Rows in a batch of at least 64 KiB.
fn many(count: i64) -> RecordBatch {
    let rows: Vec<_> = (0..count)
        .map(|id| task(id, "a title that is long", id))
        .collect();
    batch(&rows)
}

fn shared(id: u64, rows: impl Into<Batch>) -> Batch {
    Batch::shared(BatchId(id), rows.into().rows)
}

#[test]
fn rows_are_found_by_key_and_by_position() {
    let mut rows = [task(1, "b", 20), task(2, "a", 10), task(3, "c", 20)];
    rows[0].title = None;
    rows[2].pos = None;
    let table = table(&rows);
    assert_eq!(ids(&table), [2, 1, 3], "NULL comes last");
    assert_eq!(table.get(&1), Some(rows[0]));
    assert_eq!(table.at(0), Some(rows[1]));
    assert_eq!(table.position_of(&3), Some(2));
    assert_eq!((table.get(&4), table.at(3)), (None, None));
    assert_eq!(table.position_of(&4), None);
    let two: Vec<_> = table.rows(1..9).collect();
    assert_eq!(two, [(&1, rows[0]), (&3, rows[2])]);
    assert_eq!((table.len(), table.version()), (3, Some(Version(1))));
}

#[test]
fn a_change_says_which_rows_and_columns_are_different() {
    let mut table = table(&[task(1, "a", 1), task(2, "b", 2), task(3, "c", 3)]);
    let done = TaskRow {
        done: true,
        ..task(2, "b", 9)
    };
    // The added row of 2 comes before the removed one.
    let change = delta(&[
        (done, 1),
        (task(4, "d", 0), 1),
        (task(1, "a", 1), -1),
        (task(2, "b", 2), -1),
        (task(3, "c", 3), -1),
        (task(3, "x", 3), 1),
    ]);
    let summary = table.apply_bundle(change).unwrap();
    let expected = ChangeSummary {
        version: Version(2),
        replaced: false,
        rows: vec![
            updated(2, &[DONE, POS]),
            ChangedRow::Inserted { key: 4 },
            ChangedRow::Removed { key: 1 },
            updated(3, &[TITLE]),
        ],
    };
    assert_eq!(summary, expected);
    assert_eq!(ids(&table), [4, 3, 2]);
    assert_eq!(table.at(2), Some(done));
}

#[test]
fn changes_that_cancel_out_are_not_reported() {
    let (a, b, c) = (task(1, "a", 1), task(1, "b", 1), task(1, "c", 1));
    let other = task(2, "x", 1);
    let cases: [(&[_], &[ChangedRow<i64>]); 7] = [
        // The same row again.
        (&[(a, -1), (a, 1)], &[]),
        // A row that comes and goes.
        (&[(other, 1), (other, -1)], &[]),
        (&[(b, 1), (b, -1)], &[]),
        (&[(a, 0), (b, 0)], &[]),
        // Several steps for one key, in any order.
        (&[(b, -1), (c, 1), (a, -1), (b, 1)], &[updated(1, &[TITLE])]),
        (&[(a, -2), (b, 1), (a, 1)], &[updated(1, &[TITLE])]),
        (
            &[(a, -1), (b, 1), (b, -1)],
            &[ChangedRow::Removed { key: 1 }],
        ),
    ];
    for (rows, expected) in cases {
        let mut table = table(&[a]);
        let summary = table.apply_bundle(delta(rows)).unwrap();
        assert_eq!(summary.rows, expected, "{rows:?}");
        table.check().unwrap();
        // The parts of a change can also come in batches of their own.
        let mut table = self::table(&[a]);
        let parts = rows.iter().map(|row| weighted(&[*row])).collect();
        let bundle = Bundle {
            version: Version(2),
            change: Change::Delta(parts),
        };
        assert_eq!(table.apply_bundle(bundle).unwrap().rows, expected);
        table.check().unwrap();
    }
}

#[test]
fn a_wrong_change_leaves_the_table_as_it_was() {
    let (a, b) = (task(1, "a", 1), task(2, "b", 2));
    let unknown = |key: &str| BundleError::UnknownRow { key: key.into() };
    let duplicate = |key: &str| BundleError::DuplicateKey { key: key.into() };
    let cases: [(&[_], BundleError); 7] = [
        (&[(task(9, "x", 1), -1)], unknown("9")),
        (&[(task(1, "x", 1), -1)], unknown("1")),
        (&[(task(1, "x", 1), -1), (task(1, "y", 1), 1)], unknown("1")),
        (&[(a, -2)], unknown("1")),
        (&[(task(1, "x", 1), 1)], duplicate("1")),
        (&[(a, 1)], duplicate("1")),
        (&[(task(9, "x", 1), 2)], duplicate("9")),
    ];
    for (rows, expected) in cases {
        let mut table = table(&[a, b]);
        // A valid change comes first and must not stay either.
        let mut all = vec![(b, -1), (task(5, "new", 0), 1)];
        all.extend(rows);
        let rows = shared(7, weighted(&all));
        let error = table.apply_bundle(Bundle::delta(Version(2), rows));
        assert_eq!(error, Err(expected));
        assert_eq!(ids(&table), [1, 2]);
        assert_eq!(table.version(), Some(Version(1)));
        assert_eq!(table.take_released(), [BatchId(7)], "nobody needs it");
        // It has missed a change now.
        assert!(table.needs_snapshot());
        let next = table.apply_bundle(delta(&[(b, -1)]));
        assert_eq!(next, Err(BundleError::NeedsSnapshot));
        table.apply_bundle(snapshot(&[b])).unwrap();
        table.apply_bundle(delta(&[(b, -1)])).unwrap();
        assert!(table.is_empty());
    }
}

#[test]
fn a_snapshot_must_have_each_key_once() {
    let mut table = table(&[task(7, "old", 1)]);
    let (a, b) = (task(1, "a", 1), task(1, "b", 2));
    let duplicate = BundleError::DuplicateKey { key: "1".into() };
    assert_eq!(table.apply_bundle(snapshot(&[a, b])), Err(duplicate));
    let removed = Bundle::snapshot(Version(1), weighted(&[(a, -1)]));
    let unknown = BundleError::UnknownRow { key: "1".into() };
    assert_eq!(table.apply_bundle(removed), Err(unknown));
    assert_eq!(ids(&table), [7]);
    assert!(table.needs_snapshot());
    // With weights it is added up.
    let sum = weighted(&[(a, 1), (b, 1), (a, -1), (task(2, "c", 0), 1)]);
    table
        .apply_bundle(Bundle::snapshot(Version(1), sum))
        .unwrap();
    assert_eq!(ids(&table), [2, 1]);
    assert_eq!(table.get(&1), Some(b));
}

#[test]
fn a_reset_empties_the_table_until_the_next_snapshot() {
    let mut table = Table::new();
    assert!(table.needs_snapshot());
    let early = table.apply_bundle(delta(&[(task(1, "a", 1), 1)]));
    assert_eq!(early, Err(BundleError::NeedsSnapshot));
    let rows = shared(1, many(3_000));
    let summary = table
        .apply_bundle(Bundle::snapshot(Version(1), rows))
        .unwrap();
    assert!(summary.replaced && summary.rows.is_empty());
    assert_eq!(table.take_released(), []);
    assert!(
        table
            .apply_bundle(Bundle::reset(Version(2)))
            .unwrap()
            .replaced
    );
    assert_eq!(table.take_released(), [BatchId(1)]);
    assert!(table.is_empty() && table.needs_snapshot());
    table.apply_bundle(snapshot(&[task(1, "a", 1)])).unwrap();
    assert!(!table.needs_snapshot());
}

#[test]
fn older_changes_are_refused_without_harm() {
    let mut table = Table::new();
    let rows = batch(&[task(1, "a", 1)]);
    table
        .apply_bundle(Bundle::snapshot(Version(5), rows))
        .unwrap();
    let error = BundleError::OldVersion {
        shown: Version(5),
        got: Version(2),
    };
    let old = delta(&[(task(2, "b", 1), 1)]);
    assert_eq!(table.apply_bundle(old), Err(error));
    // A view in the app can change twice at one version.
    let same = weighted(&[(task(2, "b", 1), 1)]);
    table.apply_bundle(Bundle::delta(Version(5), same)).unwrap();
    assert_eq!(ids(&table), [1, 2]);
}

#[test]
fn rows_with_other_columns_are_refused() {
    let good = batch(&[task(1, "a", 1)]);
    let without = good.project(&[0, 1, 2]).unwrap();
    let swapped = good.project(&[0, 2, 1, 3]).unwrap();
    // `pos` can be NULL and `id` cannot.
    let mut row = task(1, "a", 1);
    row.pos = None;
    let null = batch(&[row]).project(&[3, 1, 2, 0]).unwrap();
    let mut unweighted = ExecBatch::new(good);
    unweighted.weights = Some(Int64Array::from(vec![1, 1]));
    let batches = [
        without.into(),
        swapped.into(),
        null.into(),
        unweighted.into(),
    ];
    let batches: [Batch; 4] = batches;
    let texts = [
        "3 columns instead of 4",
        "'title' has type Boolean instead of Utf8View",
        "'id' contains NULL",
        "a row has no weight",
    ];
    for (batch, text) in batches.into_iter().zip(texts) {
        let mut table = Table::new();
        let bundle = Bundle::snapshot(Version(1), shared(1, batch));
        let error = table.apply_bundle(bundle).unwrap_err().to_string();
        assert!(error.ends_with(text), "{error}");
        assert_eq!(table.take_released(), [BatchId(1)]);
    }
}

#[test]
fn small_batches_are_released_at_once_and_large_ones_stay() {
    let mut table = Table::new();
    let small = shared(1, batch(&[task(1, "a", 1)]));
    table
        .apply_bundle(Bundle::snapshot(Version(1), small))
        .unwrap();
    assert_eq!(table.take_released(), [BatchId(1)]);
    // Only the rows count, not the memory behind them.
    let part = shared(2, many(3_000).slice(100, 10));
    table
        .apply_bundle(Bundle::snapshot(Version(1), part))
        .unwrap();
    assert_eq!(table.take_released(), [BatchId(2)]);
    let large = many(3_000);
    let title = large.column(TITLE).to_data().buffers()[0].as_ptr();
    let large = shared(3, large);
    table
        .apply_bundle(Bundle::snapshot(Version(1), large))
        .unwrap();
    assert_eq!(table.take_released(), []);
    let kept = table.state.kept_batch(0).column(TITLE).to_data().buffers()[0].as_ptr();
    assert_eq!(kept, title, "it was not copied");
}

#[test]
fn a_row_with_weight_0_keeps_no_batch_in_use() {
    let row = |id| task(id, "a title that is long", id);
    let nothing = shared(1, weighted(&[(row(0), 0)]));
    // The same row is there, and twice more in a way that cancels out.
    let mut rows: Vec<_> = (0..3_000).map(|id| (row(id), 1)).collect();
    rows.extend([(row(0), 1), (row(0), -1)]);
    let batches = vec![nothing, shared(2, weighted(&rows))];
    let mut table = Table::new();
    let change = Change::Snapshot(batches);
    let version = Version(1);
    table.apply_bundle(Bundle { version, change }).unwrap();
    let only = ChunkInfo {
        batch: Some(BatchId(2)),
        live_rows: 3_000,
        total_rows: 3_002,
    };
    assert_eq!(table.chunks().collect::<Vec<_>>(), [only]);
    table.check().unwrap();
}

/// Where the values of a batch are in memory.
fn memory(batch: &RecordBatch) -> Vec<std::ops::Range<usize>> {
    let columns = batch.columns().iter().map(|column| column.to_data());
    let buffers = columns.flat_map(|data| {
        let nulls = data.nulls().map(|nulls| nulls.buffer().clone());
        data.buffers()
            .iter()
            .cloned()
            .chain(nulls)
            .collect::<Vec<_>>()
    });
    let ranges = buffers.map(|buffer| {
        let start = buffer.as_ptr() as usize;
        start..start + buffer.len()
    });
    ranges.filter(|range| !range.is_empty()).collect()
}

/// The store writes something else to the memory of a released batch.
#[test]
fn a_copy_does_not_use_the_memory_of_its_batch() {
    let mut rows = [task(1, "a title that is long", 1); 100];
    for (id, row) in (0..).zip(&mut rows) {
        row.id = id;
        if id % 3 == 0 {
            (row.title, row.pos) = (None, None);
        }
    }
    // As in a region of the store, the texts fill their memory. `concat` alone would copy them only if
    // most of it was unused.
    let source = batch(&rows);
    let titles = source.column(TITLE).as_string_view().gc();
    let filled = titles.data_buffers().iter().map(|buffer| buffer.capacity());
    assert!(filled.sum::<usize>() <= titles.total_buffer_bytes_used() * 2);
    let mut columns = source.columns().to_vec();
    columns[TITLE] = Arc::new(titles);
    let source = RecordBatch::try_new(source.schema(), columns).unwrap();
    let mut table = Table::new();
    let small = Bundle::snapshot(Version(1), shared(1, source.clone()));
    table.apply_bundle(small).unwrap();
    assert_eq!(table.take_released(), [BatchId(1)]);
    let old = memory(&source);
    let new = memory(table.state.kept_batch(0));
    assert!(new.len() >= 6, "{new:?}");
    let overlap = |new: &std::ops::Range<usize>| {
        let shares = |old: &std::ops::Range<usize>| old.start < new.end && new.start < old.end;
        old.iter().any(shares)
    };
    assert!(!new.iter().any(overlap));
    table.check().unwrap();
}

#[test]
fn the_rest_is_copied_out_of_a_mostly_unused_batch() {
    let count = 4_000;
    let rows = many(count);
    let row = |id| task(id, "a title that is long", id);
    let mut table = Table::new();
    table
        .apply_bundle(Bundle::snapshot(Version(1), shared(1, rows)))
        .unwrap();
    let chunk = |live_rows, total_rows, batch: Option<u64>| ChunkInfo {
        batch: batch.map(BatchId),
        live_rows,
        total_rows,
    };
    // A quarter is still enough.
    let gone: Vec<_> = (1_000..count).map(|id| (row(id), -1)).collect();
    table.apply_bundle(delta(&gone)).unwrap();
    assert!(table.chunks().eq([chunk(1_000, 4_000, Some(1))]));
    assert_eq!(table.take_released(), []);
    table.apply_bundle(delta(&[(row(500), -1)])).unwrap();
    assert!(table.chunks().eq([chunk(999, 999, None)]));
    assert_eq!(table.take_released(), [BatchId(1)]);
    assert_eq!(table.get(&999), Some(row(999)));
    assert_eq!((table.get(&500), table.len()), (None, 999));
    table.check().unwrap();
    // Most rows of this large batch are removed ones, so it does not stay either.
    let all: Vec<_> = (0..count).filter(|id| *id != 500 && *id < 1_000).collect();
    let mut change: Vec<_> = all.iter().map(|&id| (row(id), -1)).collect();
    let more = (5_000..7_000).map(|id| (row(id), 1));
    change.extend(more.clone());
    change.extend(more.map(|(row, _)| (row, -1)));
    change.push((row(9_000), 1));
    let change = shared(2, weighted(&change));
    table
        .apply_bundle(Bundle::delta(Version(3), change))
        .unwrap();
    assert_eq!(table.take_released(), [BatchId(2)]);
    assert_eq!(ids(&table), [9_000]);
}

#[test]
fn many_small_changes_do_not_fill_the_memory() {
    let mut table = table(&[]);
    for id in 0..5_000 {
        table
            .apply_bundle(delta(&[(task(id, "a", -id), 1)]))
            .unwrap();
        assert!(table.chunks().count() <= MAX_SMALL_CHUNKS + 10);
    }
    let total: usize = table.chunks().map(|chunk| chunk.total_rows).sum();
    assert_eq!((total, table.len()), (5_000, 5_000));
    table.check().unwrap();
}

/// Do something with a table directly and with the worker, and compare.
#[test]
fn a_prepared_update_gives_the_same_as_a_direct_one() {
    let worker = Worker::new().unwrap();
    let (mut direct, mut prepared) = (Table::new(), Table::new());
    let row = |id: i64, pos| task(id, "a title that is long", pos);
    let mut change = Vec::new();
    for id in 0..1_500 {
        change.extend([(row(id, id), -1), (row(id, 9_000 - id), 1)]);
    }
    let bundles = [
        Bundle::snapshot(Version(1), many(12_000)),
        Bundle::delta(Version(2), weighted(&change)),
        Bundle::reset(Version(3)),
        Bundle::snapshot(Version(4), many(5)),
    ];
    assert!(
        bundles
            .iter()
            .map(Bundle::is_large)
            .eq([true, true, false, false])
    );
    for bundle in bundles {
        let before = ids(&prepared);
        let (sender, ready) = channel();
        let done = move || sender.send(()).unwrap();
        let preparation = prepared.prepare_update(bundle.clone(), &worker, done);
        assert_eq!(ids(&prepared), before, "it still shows the old rows");
        ready.recv().unwrap();
        let Ok(update) = preparation.unwrap().try_finish() else {
            panic!("it said that it is ready");
        };
        assert_eq!(ids(&prepared), before);
        let summary = prepared.commit_prepared(update);
        assert_eq!(summary, direct.apply_bundle(bundle));
        assert!(prepared.rows(0..usize::MAX).eq(direct.rows(0..usize::MAX)));
        assert_eq!(prepared.version(), direct.version());
        assert_eq!(prepared.needs_snapshot(), direct.needs_snapshot());
        prepared.check().unwrap();
    }
}

#[test]
fn during_a_preparation_changes_wait_and_a_snapshot_overtakes() {
    let worker = Worker::new().unwrap();
    let (a, b) = (task(1, "a", 1), task(2, "b", 2));
    let mut table = table(&[a]);
    let preparation = table.prepare_update(delta(&[(b, 1)]), &worker, || {});
    let update = preparation.unwrap().finish();
    let next = table.apply_bundle(delta(&[(a, -1)]));
    assert_eq!(next, Err(BundleError::Preparing));
    // The refused change did not break anything, but this snapshot is newer.
    table.apply_bundle(snapshot(&[b])).unwrap();
    assert_eq!(table.commit_prepared(update), Err(BundleError::Outdated));
    assert_eq!(ids(&table), [2]);
    table.apply_bundle(delta(&[(a, 1)])).unwrap();

    // The update of one table does not fit another.
    let mut other = self::table(&[a]);
    let preparation = other.prepare_update(delta(&[(b, 1)]), &worker, || {});
    let update = preparation.unwrap().finish();
    assert_eq!(table.commit_prepared(update), Err(BundleError::Outdated));
    assert_eq!(ids(&table), [1, 2]);
}

/// Both have the same rows as their base.
#[test]
fn a_prepared_snapshot_overtakes_another_prepared_update() {
    let worker = Worker::new().unwrap();
    let (a, b, c) = (task(1, "a", 1), task(2, "b", 2), task(3, "c", 3));
    let wrong = delta(&[(task(9, "x", 1), -1)]);
    for first in [delta(&[(b, 1)]), wrong] {
        let mut table = table(&[a]);
        let first = table.prepare_update(first, &worker, || {}).unwrap();
        let second = table.prepare_update(snapshot(&[c]), &worker, || {});
        let commit = table.commit_prepared(first.finish());
        assert_eq!(commit, Err(BundleError::Outdated));
        assert_eq!(ids(&table), [1]);
        assert!(!table.needs_snapshot());
        table.commit_prepared(second.unwrap().finish()).unwrap();
        assert_eq!(ids(&table), [3]);
        table.apply_bundle(delta(&[(a, 1)])).unwrap();
        assert_eq!(ids(&table), [1, 3]);
    }
}

#[test]
fn a_failed_preparation_is_reported_by_the_commit() {
    let worker = Worker::new().unwrap();
    let mut table = table(&[task(1, "a", 1)]);
    let wrong = delta(&[(task(9, "x", 1), -1)]);
    let update = table
        .prepare_update(wrong, &worker, || {})
        .unwrap()
        .finish();
    let unknown = BundleError::UnknownRow { key: "9".into() };
    assert_eq!(table.commit_prepared(update), Err(unknown));
    assert_eq!(ids(&table), [1]);
    assert!(table.needs_snapshot());
}

/// The store writes over a released batch, so the worker must not read it anymore.
#[test]
fn a_batch_is_not_released_while_the_worker_reads_it() {
    let worker = Worker::new().unwrap();
    let mut table = Table::new();
    let rows = shared(1, many(3_000));
    table
        .apply_bundle(Bundle::snapshot(Version(1), rows))
        .unwrap();
    // The worker cannot begin before this ends.
    let mut busy = self::table(&[]);
    let (go, wait) = channel::<()>();
    let block = move || wait.recv().unwrap();
    let blocked = busy.prepare_update(delta(&[]), &worker, block).unwrap();
    let change = delta(&[(task(0, "a title that is long", 0), -1)]);
    let preparation = table.prepare_update(change, &worker, || {}).unwrap();
    table.apply_bundle(Bundle::reset(Version(3))).unwrap();
    assert_eq!(table.take_released(), [], "the worker still needs it");
    go.send(()).unwrap();
    drop(preparation.finish());
    drop(blocked.finish());
    // The rest of the last job is done when the next one is.
    let more = busy.prepare_update(snapshot(&[]), &worker, || {});
    drop(more.unwrap().finish());
    assert_eq!(table.take_released(), [BatchId(1)]);
}

#[test]
fn masks_name_the_columns_of_the_query() {
    let columns = ColumnMask::of(TITLE) | ColumnMask::of(POS);
    assert_eq!(
        updated(1, &[POS, TITLE]),
        ChangedRow::Updated { key: 1, columns }
    );
    assert_eq!(updated(1, &[]).key(), &1);
}
