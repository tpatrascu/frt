use std::collections::BTreeMap;

use frt_sync::schema::ColumnType;

use super::*;
use crate::answer::Answer;
use crate::app::{Package, Query};
use crate::bundle::Change;
use crate::grant::AppId;
use crate::index::Index;
use crate::live_tests::{begin_with, text};
use crate::test_store::{TempDir, open, reports};
use crate::waiting::rows_of;

const TEXT: ColumnType = ColumnType::Text { max_bytes: 100 };
const ID: ColumnType = ColumnType::UInt64;

/// Lists with different values share a source. A row that moves from one to the other leaves the
/// first and joins the second.
#[test]
fn lists_with_other_values_share_a_source() {
    let live = Query::new(
        "SELECT id, done FROM tasks WHERE title = $1 AND id > $2",
        &[TEXT, ID],
    );
    let mut test = begin_with(&reports(), &[live]);
    let zero = Value::UInt64(0);
    let paint = test.group.add(0, &[text("Paint"), zero.clone()]).unwrap();
    let clean = test.group.add(0, &[text("Clean"), zero]).unwrap();
    let late = test
        .group
        .add(0, &[text("Clean"), Value::UInt64(5)])
        .unwrap();
    let none = test.group.add(0, &[Value::Null, Value::UInt64(0)]).unwrap();
    for live in [paint, clean, late, none] {
        test.seen.load(&test.group, live);
    }
    test.wait_views(1);
    assert_eq!(test.seen.rows[&paint].len(), 1);

    test.write("UPDATE tasks SET title = 'Clean' WHERE space = 7 AND id = 1");
    let bundle = test.group.take().unwrap();
    let row = vec![Value::UInt64(1), Value::Bool(false)];
    let found: BTreeMap<_, _> = (bundle.parts.iter())
        .map(|part| match &part.change {
            Change::Delta(batch) => (part.live, rows_of(batch).unwrap()),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        found,
        BTreeMap::from([(paint, vec![(row.clone(), -1)]), (clean, vec![(row, 1)])])
    );
    test.seen.apply(bundle);

    // Nobody shows this one, and nobody shows what changes here.
    let told = test.told();
    test.insert(4, "Other");
    test.write("UPDATE tasks SET due = 5 WHERE space = 7 AND id = 1");
    assert_eq!(test.take(), 0);
    assert_eq!(test.told(), told);

    // Other values need no other source.
    test.group
        .change(late, &[text("Other"), Value::UInt64(3)])
        .unwrap();
    test.seen
        .until(&test.group, |seen| seen.rows[&late].len() == 1);
    test.wait_views(1);
    for live in [paint, clean, none] {
        test.group.remove(live);
    }
    test.insert(5, "Other");
    test.take();
    assert_eq!(test.seen.rows[&late].len(), 2);
    test.wait_views(1);
    test.group.remove(late);
    test.wait_views(0);
}

/// A calculation that fails for a row ends only the lists that have this row.
#[test]
fn a_row_of_another_list_ends_nothing() {
    let sql = "SELECT 1 / (id - 9) AS n FROM tasks WHERE title = $1";
    let mut test = begin_with(&reports(), &[Query::new(sql, &[TEXT])]);
    let good = test.group.add(0, &[text("Paint")]).unwrap();
    let bad = test.group.add(0, &[text("Clean")]).unwrap();
    for live in [good, bad] {
        test.seen.load(&test.group, live);
    }
    test.insert(9, "Clean");
    test.seen
        .until(&test.group, |seen| seen.ended.contains_key(&bad));
    assert_eq!(test.seen.ended, BTreeMap::from([(bad, Answer::Invalid)]));
    test.insert(10, "Paint");
    test.take();
    assert_eq!(test.seen.rows[&good].values().sum::<i64>(), 2);
    assert_eq!(test.seen.snapshots[&good], 1);
}

#[test]
fn the_developer_learns_which_lists_have_no_index() {
    let dir = TempDir::new();
    let store = open(dir.path());
    let live = [
        // The key is `(space, id)`.
        Query::new("SELECT id FROM tasks WHERE space = $1", &[ID]),
        Query::new(
            "SELECT id FROM tasks WHERE id IN ($1) AND space = $1",
            &[ID],
        ),
        Query::new("SELECT id FROM tasks", &[]),
        Query::new("SELECT id FROM tasks WHERE id = $1", &[ID]),
        Query::new(
            "SELECT id FROM tasks WHERE space = $1 AND title = $2",
            &[ID, TEXT],
        ),
        Query::new(
            "SELECT id FROM tasks WHERE due < $1",
            &[ColumnType::Timestamp],
        ),
        Query::new("SELECT count(*) AS n FROM tasks WHERE id = $1", &[ID]),
        // The calculation does not matter for the index.
        Query::new("SELECT id + 1 AS n FROM tasks WHERE title = $1", &[TEXT]),
    ];
    let install = |app, indexes: &[Index]| {
        let package = Package {
            live: &live,
            indexes,
            ..Package::default()
        };
        let app = store.install(AppId(app), &reports(), package).unwrap();
        app.lists_without_index().to_vec()
    };
    assert_eq!(install(1, &[]), [3, 4, 5, 7]);
    let indexes = [
        Index::new("tasks", &["title", "space", "due"]),
        Index::new("tasks", &["due"]),
        Index::new("lists", &["id"]),
    ];
    assert_eq!(install(2, &indexes), [3]);
}

#[test]
fn a_null_condition_does_not_match_a_null_in_a_change() {
    let query = Query::new(
        "SELECT id FROM tasks WHERE due = $1",
        &[ColumnType::Timestamp],
    );
    let mut test = begin_with(&reports(), &[query]);
    let id = test.group.add(0, &[Value::Null]).unwrap();
    test.seen.load(&test.group, id);
    assert!(test.seen.rows[&id].is_empty());
    test.insert(3, "No due date");
    assert_eq!(test.take(), 0);
}
