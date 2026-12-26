//! Tests of [`WindowedLiveTable`]. Random ones are in `frt-sim`.

use crate::bundle::{Bundle, Version};
use crate::test_rows::{Task, batch, task};
use crate::window::{WindowRange, WindowValue, WindowedLiveTable};

const MARGIN: usize = 50;

fn range(low: i64, high: i64) -> WindowRange<i64> {
    WindowRange { low, high }
}

/// A list in the store, and the part of it in the app.
struct List {
    all: Vec<i64>,
    window: WindowedLiveTable<Task>,
    asked: usize,
}

impl List {
    fn new(all: impl IntoIterator<Item = i64>, start: WindowRange<i64>) -> Self {
        let mut list = Self {
            all: all.into_iter().collect(),
            window: WindowedLiveTable::new(start, MARGIN),
            asked: 0,
        };
        list.load(start);
        list
    }

    fn load(&mut self, range: WindowRange<i64>) {
        let inside = self.all.iter().filter(|pos| range.contains(**pos));
        let rows: Vec<_> = inside.map(|&pos| task(pos, "", pos)).collect();
        let bundle = Bundle::snapshot(Version(1), batch(&rows));
        self.window.apply_bundle(bundle).unwrap();
        self.window.range_loaded();
        assert_eq!(self.window.range(), range);
    }

    /// Scroll until nothing has to be loaded. The visible rows are the 20 from `first` on.
    fn show(&mut self, first: i64) {
        loop {
            let table = self.window.table();
            let start = table.position_of(&first).unwrap_or(0);
            let Some(range) = self.window.scroll_to(start..start + 20) else {
                break;
            };
            assert_eq!(self.window.scroll_to(0..1), None, "one request at a time");
            self.asked += 1;
            assert!(self.asked < 100, "it never ends");
            self.load(range);
        }
    }

    fn loaded(&self) -> Vec<i64> {
        let table = self.window.table();
        table.rows(0..usize::MAX).map(|(id, _)| *id).collect()
    }
}

#[test]
fn the_range_follows_the_visible_rows() {
    let mut list = List::new((0..100_000).map(|n| n * 10), range(50_000, 51_000));
    for first in (50_000..60_000)
        .step_by(200)
        .chain((50_000..60_000).rev().step_by(200))
    {
        let first = first / 10 * 10;
        list.show(first);
        let loaded = list.loaded();
        assert!(loaded[0] <= first - 25 * 10);
        assert!(*loaded.last().unwrap() >= first + (19 + 25) * 10);
        assert!(loaded.len() < 20 + 9 * MARGIN, "{}", loaded.len());
    }
    // Only when it is near an end, not with every step.
    assert!(list.asked < 60, "{}", list.asked);
}

#[test]
fn it_finds_rows_behind_a_gap_and_stops_at_the_ends() {
    // Two groups that are very far apart.
    let far = 1_000_000_000_000;
    let mut list = List::new((0..30).chain(far..far + 30), range(0, 10));
    list.show(0);
    assert_eq!(list.loaded(), list.all);
    assert_eq!(list.window.range().low, i64::MIN);
    // At the last row, nothing below is in reserve, so it looks further.
    list.show(far + 10);
    assert_eq!(list.loaded(), list.all);
    assert_eq!(list.window.range(), range(i64::MIN, i64::MAX));

    let mut empty = List::new([], range(5, 5));
    empty.show(0);
    assert_eq!(empty.window.range(), range(i64::MIN, i64::MAX));

    // The number of all rows says that there is nothing more.
    let mut list = List::new(0..30, range(0, 100));
    list.window.set_total(30);
    list.show(0);
    assert_eq!((list.asked, list.window.total()), (0, Some(30)));
    list.window.set_total(31);
    list.show(0);
    assert!(list.asked > 0);
}

#[test]
fn it_can_jump_and_a_new_jump_replaces_the_last() {
    let mut list = List::new(0..100_000, range(0, 200));
    list.window.jump_to(5_000);
    let target = list.window.jump_to(70_000);
    assert!(target.contains(70_000) && !target.contains(5_000));
    list.load(target);
    list.show(70_000);
    assert!(list.loaded().contains(&69_975) && list.loaded().contains(&70_044));
}

#[test]
fn many_rows_with_the_same_value_do_not_ask_for_ever() {
    let rows: Vec<_> = (0..1_000).map(|id| task(id, "", 5)).collect();
    let mut window = WindowedLiveTable::<Task>::new(range(5, 5), MARGIN);
    let bundle = Bundle::snapshot(Version(1), batch(&rows));
    window.apply_bundle(bundle).unwrap();
    assert_eq!(window.scroll_to(500..520), None);
}

#[test]
fn values_are_counted_in_their_order() {
    fn check<T: WindowValue + std::fmt::Debug>(sorted: &[T]) {
        assert!(sorted.is_sorted_by(|a, b| a < b && a.number() < b.number()));
        for &value in sorted {
            assert_eq!(T::from_number(value.number()), value);
        }
        assert_eq!(sorted[0].number(), 0);
        assert_eq!(sorted.last().unwrap().number(), T::LAST);
    }
    check(&[i64::MIN, -1, 0, 1, i64::MAX]);
    check(&[i32::MIN, -1, 0, 1, i32::MAX]);
    check(&[u64::MIN, 1, u64::MAX]);
}
